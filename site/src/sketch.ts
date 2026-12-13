import {
	defineSketch,
	type LightMapData,
	type Material,
	type StandardValues,
} from "@null3d/engine";
import { createFirstPersonControls } from "@null3d/controls";

type Mode = "day" | "night";

interface Look {
	background: string;
	environment: number;
	exposure: number;
}

interface DemoConfig {
	scene: string;
	lightMap: string;
	nightLightMap: string;
	uvSet: 0 | 1;
	lightMapIntensity: number;
	look: Record<Mode, Look>;
	litMaterials: string[];
	lightNames: string[];
	camera: {
		position: [number, number, number];
		target: [number, number, number];
		fov: number;
	};
}

interface BakedMap {
	texture: LightMapData["texture"];
	directionTexture: LightMapData["directionTexture"];
	floor: number;
}

interface SketchData {
	base: string;
	probe?: boolean;
}

/** How long the exposure dip lasts around a map swap, in seconds. */
const SWAP_SECONDS = 0.3;
/** The exposure at the middle of the dip, as a share of the darker look. */
const DIP_SHARE = 0.3;

/**
 * The tone curve of each look. The day curve keeps the clipped sun pool's
 * colour and grain; the night's approved grade was set on AgX.
 */
const TONE: Record<Mode, "neutral" | "agx"> = { day: "neutral", night: "agx" };

/**
 * A node of a loaded model that can take a light intensity, such as a glTF
 * punctual light. The model's own lights are switched off because its baked
 * map already holds their light.
 */
function switchOff(node: unknown): void {
	const light = node as { setIntensity?: (value: number) => void } | undefined;
	if (light && typeof light.setIntensity === "function") light.setIntensity(0);
}

export default defineSketch(async (ctx) => {
	const { scene, assets, post, data, page, input, quality } = ctx;
	const { base, probe: cameraProbe } = data as SketchData;
	const config = (await assets.loadJson(`${base}demo.json`)) as DemoConfig;

	const [prefab, lightMap, environment] = await Promise.all([
		assets.loadGltf(`${base}${config.scene}`),
		assets.loadLightMap(`${base}${config.lightMap}`, {
			uvSet: config.uvSet,
		}),
		assets.builtinEnvironment("room"),
	]);

	const baked = (map: LightMapData): BakedMap => {
		const floor = map.metadata.minRadiance;
		return {
			texture: map.texture,
			directionTexture: map.directionTexture,
			floor: typeof floor === "number" ? floor : 0,
		};
	};
	const dayMap = baked(lightMap);

	const lit = new Set(config.litMaterials);
	const litMaterials: Material<StandardValues>[] = [];
	for (const entry of prefab.materialValues) {
		if (entry.unlit || !lit.has(entry.name)) continue;
		// The map holds the diffuse light. A metal has no diffuse response, so
		// it keeps the reflection that the room probe gives it instead.
		const metal = (entry.values.metalness ?? 1) >= 0.5;
		for (const material of entry.materials) {
			material.setMaps({
				lightMap: dayMap.texture,
				lightMapDirection: dayMap.directionTexture,
			});
			material.set({
				lightMapIntensity: config.lightMapIntensity,
				lightMapMinRadiance: dayMap.floor,
				// The map holds the room's diffuse light. The environment's
				// diffuse would add a second, flat share of it.
				environmentDiffuse: false,
				probeReflections: metal,
				envIntensity: metal ? 1 : 0,
			});
			litMaterials.push(material);
		}
	}

	const room = scene.instantiate(prefab);
	for (const name of config.lightNames) switchOff(room.find(name));

	// The room's own surfaces light its metals and its blockers, which a diffuse
	// light map cannot light. The built-in environment keeps them lit where a
	// low quality preset turns the captured probe off.
	const bounds = prefab.bounds;
	const probe = scene.createReflectionProbe({
		box: { min: [...bounds.min], max: [...bounds.max] },
		position: [...bounds.center],
		blend: 0.5,
		intensity: 1,
	});

	// The scene draws at the canvas's full resolution: the frame governor may
	// lower its settings, but it never upscales a smaller buffer.
	quality.set({ minRenderScale: 1, maxRenderScale: 1, maxAnisotropy: 16 });

	scene.setEnvironment(environment, { intensity: config.look.day.environment });
	scene.setBackground(config.look.day.background);
	post.set({ toneMapping: TONE.day, exposure: config.look.day.exposure });

	const camera = scene.createPerspectiveCamera({
		fov: config.camera.fov,
		position: config.camera.position,
		target: config.camera.target,
	});
	scene.setActiveCamera(camera);

	// The control looks with the mouse or one finger. When two fingers are down
	// the sketch pans instead, so the control sees no touches and cannot turn
	// the view. Its own movement is off; the site moves the camera.
	const makeControls = () => {
		const twoFingers = () => input.touches.length >= 2;
		const lookInput = {
			get pointer() {
				// The primary touch also sets the pointer's button, so mask both
				// while the sketch owns the two-finger gesture.
				return twoFingers()
					? {
							...input.pointer,
							buttons: 0,
							dragDx: 0,
							dragDy: 0,
							dx: 0,
							dy: 0,
						}
					: input.pointer;
			},
			get touches() {
				return twoFingers() ? [] : input.touches;
			},
			isDown: input.isDown.bind(input),
		};
		return createFirstPersonControls(
			{ input: lookInput } as unknown as typeof ctx,
			camera,
			{
				movementSpeed: 0,
				lookSpeed: 1,
				pointerSpeed: 1,
			},
		);
	};
	let controls = makeControls();
	const moveSpeed = 1.2;
	const start = {
		position: [...config.camera.position] as [number, number, number],
		target: [...config.camera.target] as [number, number, number],
	};

	// The wheel dollies the camera along the view. Keep it inside the room,
	// clear of the walls and the floor and ceiling.
	const wallMargin = 0.35;
	const zoomMin = [
		bounds.min[0] + wallMargin,
		bounds.min[1] + wallMargin,
		bounds.min[2] + wallMargin,
	];
	const zoomMax = [
		bounds.max[0] - wallMargin,
		bounds.max[1] - wallMargin,
		bounds.max[2] - wallMargin,
	];
	const zoomTarget = [...start.position];
	const zoomCurrent = [...start.position];
	const forward = [0, 0, 0];
	const PAN_METERS_PER_PIXEL = 0.005;
	const PINCH_METERS_PER_PIXEL = 0.005;
	let panMid: [number, number] | null = null;
	let panDistance: number | null = null;
	const clampAxis = (value: number, axis: number) =>
		Math.min(zoomMax[axis], Math.max(zoomMin[axis], value));

	// The day map is drawn first. The night map arrives once the scene is live,
	// so the first switch does not wait. Neither map carries a direction.
	let current: Mode = "day";
	let desired: Mode = "day";
	let nightMap: BakedMap | null = null;
	let nightLoading = false;
	let nightInstant = false;
	let readyFrames = 0;
	let swap: { elapsed: number; target: Mode } | null = null;

	function paint(map: BakedMap): void {
		for (const material of litMaterials) {
			material.setMaps({
				lightMap: map.texture,
				lightMapDirection: map.directionTexture,
			});
			material.set({ lightMapMinRadiance: map.floor });
		}
	}

	function dress(mode: Mode): void {
		const look = config.look[mode];
		paint(mode === "day" ? dayMap : nightMap!);
		scene.setEnvironment(environment, { intensity: look.environment });
		scene.setBackground(look.background);
		post.set({ toneMapping: TONE[mode], exposure: look.exposure });
		probe.capture();
		current = mode;
	}

	function switchTo(target: Mode, instant: boolean): void {
		desired = target;
		nightInstant = instant;
		if (target === current) {
			swap = null;
			post.set({ exposure: config.look[current].exposure });
			return;
		}
		if (target === "night" && !nightMap) {
			void loadNight();
			return;
		}
		if (instant) {
			swap = null;
			dress(target);
			return;
		}
		swap = { elapsed: 0, target };
	}

	async function loadNight(): Promise<void> {
		if (nightMap || nightLoading) return;
		nightLoading = true;
		try {
			const map = await assets.loadLightMap(`${base}${config.nightLightMap}`, {
				uvSet: config.uvSet,
			});
			nightMap = baked(map);
			if (desired === "night") switchTo("night", nightInstant);
			// Let the frames that draw the night map finish before the page
			// shows the canvas.
			readyFrames = 2;
		} catch (error) {
			console.error(error);
			page.post("night-failed");
		} finally {
			nightLoading = false;
		}
	}

	page.onMessage((type, value) => {
		if (type === "preload") {
			void loadNight();
			return;
		}
		if (type === "mode") {
			const message = value as { target?: unknown; reduced?: unknown } | null;
			if (message && (message.target === "day" || message.target === "night")) {
				switchTo(message.target, message.reduced === true);
			}
			return;
		}
		if (type === "reset") {
			for (let k = 0; k < 3; k++) {
				zoomTarget[k] = start.position[k];
				zoomCurrent[k] = start.position[k];
			}
			camera.setPosition(...start.position);
			camera.lookAt(...start.target);
			// Rebuild the control so its private look speed and drag state are
			// discarded; the new one takes the exact start pose from the camera.
			controls = makeControls();
			return;
		}
		if (type !== "zoom" || typeof value !== "number" || !Number.isFinite(value)) {
			return;
		}
		controls.getDirection(forward);
		for (let k = 0; k < 3; k++) {
			zoomTarget[k] = Math.min(
				zoomMax[k],
				Math.max(zoomMin[k], zoomTarget[k] + forward[k] * value),
			);
		}
	});

	return {
		onUpdate(dt) {
			controls.update(dt);
			// Two fingers pan over the floor: their midpoint's sideways motion
			// moves along the camera's right, and its upward motion moves along
			// the camera's forward. The camera keeps its height and stays inside
			// the same room box as the keys and the wheel.
			const touches = input.touches;
			if (touches.length >= 2) {
				const midX = (touches[0].x + touches[1].x) / 2;
				const midY = (touches[0].y + touches[1].y) / 2;
				const distance = Math.hypot(
					touches[0].x - touches[1].x,
					touches[0].y - touches[1].y,
				);
				if (panMid && panDistance !== null) {
					const dx = midX - panMid[0];
					const dy = midY - panMid[1];
					const spread = distance - panDistance;
					if (dx !== 0 || dy !== 0 || spread !== 0) {
						controls.getDirection(forward);
						if (dx !== 0 || dy !== 0) {
							const length = Math.hypot(forward[0], forward[2]) || 1;
							const fx = forward[0] / length;
							const fz = forward[2] / length;
							const along = -dy * PAN_METERS_PER_PIXEL;
							const across = dx * PAN_METERS_PER_PIXEL;
							const moveX = fx * along - fz * across;
							const moveZ = fz * along + fx * across;
							zoomTarget[0] = clampAxis(zoomTarget[0] + moveX, 0);
							zoomTarget[2] = clampAxis(zoomTarget[2] + moveZ, 2);
							zoomCurrent[0] = clampAxis(zoomCurrent[0] + moveX, 0);
							zoomCurrent[2] = clampAxis(zoomCurrent[2] + moveZ, 2);
						}
						if (spread !== 0) {
							// A spread of the fingers dollies along the view, as
							// the wheel does, and takes the same room clamp.
							const dolly = spread * PINCH_METERS_PER_PIXEL;
							for (let k = 0; k < 3; k++) {
								zoomTarget[k] = clampAxis(
									zoomTarget[k] + forward[k] * dolly,
									k,
								);
							}
						}
					}
				}
				panMid = [midX, midY];
				panDistance = distance;
			} else {
				panMid = null;
				panDistance = null;
			}
			if (readyFrames > 0) {
				readyFrames -= 1;
				if (readyFrames === 0) page.post("night-ready");
			}
			if (swap) {
				swap.elapsed += dt;
				if (swap.elapsed >= SWAP_SECONDS / 2 && current !== swap.target) {
					dress(swap.target);
				}
				const t = Math.min(1, swap.elapsed / SWAP_SECONDS);
				const swell = t < 0.5 ? t * 2 : (1 - t) * 2;
				const eased = swell * swell * (3 - 2 * swell);
				const look = config.look[current];
				const dip =
					DIP_SHARE *
					Math.min(config.look.day.exposure, config.look.night.exposure);
				post.set({ exposure: look.exposure + (dip - look.exposure) * eased });
				if (t >= 1) {
					post.set({ exposure: config.look[current].exposure });
					swap = null;
				}
			}
			const forwardKey =
				(input.isDown("KeyW") ? 1 : 0) - (input.isDown("KeyS") ? 1 : 0);
			const strafeKey =
				(input.isDown("KeyD") ? 1 : 0) - (input.isDown("KeyA") ? 1 : 0);
			const liftKey =
				(input.isDown("KeyR") ? 1 : 0) - (input.isDown("KeyF") ? 1 : 0);
			if (forwardKey !== 0 || strafeKey !== 0 || liftKey !== 0) {
				controls.getDirection(forward);
				const length = Math.hypot(forward[0], forward[2]) || 1;
				const fx = forward[0] / length;
				const fz = forward[2] / length;
				const step = moveSpeed * dt;
				const delta = [
					(fx * forwardKey - fz * strafeKey) * step,
					liftKey * step,
					(fz * forwardKey + fx * strafeKey) * step,
				];
				for (let k = 0; k < 3; k++) {
					zoomTarget[k] = Math.min(
						zoomMax[k],
						Math.max(zoomMin[k], zoomTarget[k] + delta[k]),
					);
					zoomCurrent[k] = Math.min(
						zoomMax[k],
						Math.max(zoomMin[k], zoomCurrent[k] + delta[k]),
					);
				}
			}
			const share = 1 - Math.exp(-12 * dt);
			for (let k = 0; k < 3; k++) {
				zoomCurrent[k] += (zoomTarget[k] - zoomCurrent[k]) * share;
			}
			camera.setPosition(zoomCurrent[0], zoomCurrent[1], zoomCurrent[2]);
			if (cameraProbe) {
				controls.getDirection(forward);
				page.post("camera", [
					zoomCurrent[0],
					zoomCurrent[1],
					zoomCurrent[2],
					forward[0],
					forward[1],
					forward[2],
					zoomMin[0],
					zoomMin[1],
					zoomMin[2],
					zoomMax[0],
					zoomMax[1],
					zoomMax[2],
				]);
			}
		},
	};
});
