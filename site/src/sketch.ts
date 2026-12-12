import { defineSketch } from "@null3d/engine";
import { createFirstPersonControls } from "@null3d/controls";

interface DemoConfig {
	scene: string;
	lightMap: string;
	uvSet: 0 | 1;
	lightMapIntensity: number;
	litMaterials: string[];
	lightNames: string[];
	camera: {
		position: [number, number, number];
		target: [number, number, number];
		fov: number;
	};
}

interface SketchData {
	base: string;
}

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
	const { scene, assets, post, data, page, input } = ctx;
	const { base } = data as SketchData;
	const config = (await assets.loadJson(`${base}demo.json`)) as DemoConfig;

	const [prefab, lightMap, environment] = await Promise.all([
		assets.loadGltf(`${base}${config.scene}`),
		assets.loadLightMap(`${base}${config.lightMap}`, {
			uvSet: config.uvSet,
		}),
		assets.builtinEnvironment("room"),
	]);

	const floor = lightMap.metadata.minRadiance;
	const minRadiance = typeof floor === "number" ? floor : 0;

	const lit = new Set(config.litMaterials);
	for (const entry of prefab.materialValues) {
		if (entry.unlit || !lit.has(entry.name)) continue;
		// The map holds the diffuse light. A metal has no diffuse response, so
		// it keeps the reflection that the room probe gives it instead.
		const metal = (entry.values.metalness ?? 1) >= 0.5;
		for (const material of entry.materials) {
			material.setMaps({
				lightMap: lightMap.texture,
				lightMapDirection: lightMap.directionTexture,
			});
			material.set({
				lightMapIntensity: config.lightMapIntensity,
				lightMapMinRadiance: minRadiance,
				probeReflections: metal,
				envIntensity: metal ? 1 : 0,
			});
		}
	}

	const room = scene.instantiate(prefab);
	for (const name of config.lightNames) switchOff(room.find(name));

	// The room's own surfaces light its metals and its blockers, which a diffuse
	// light map cannot light. The built-in environment keeps them lit where a
	// low quality preset turns the captured probe off.
	const bounds = prefab.bounds;
	scene.setEnvironment(environment, { intensity: 1 });
	scene.createReflectionProbe({
		box: { min: [...bounds.min], max: [...bounds.max] },
		position: [...bounds.center],
		blend: 0.5,
		intensity: 1,
	});

	scene.setBackground("#8ec5f0");
	post.set({ toneMapping: "agx", exposure: 1.05 });

	const camera = scene.createPerspectiveCamera({
		fov: config.camera.fov,
		position: config.camera.position,
		target: config.camera.target,
	});
	scene.setActiveCamera(camera);

	// The control looks; the site moves with the game's keys. Its own movement is
	// off so a drag only looks and the wheel dolly owns the position.
	const makeControls = () =>
		createFirstPersonControls(ctx, camera, {
			movementSpeed: 0,
			lookSpeed: 1,
			pointerSpeed: 1,
		});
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

	page.onMessage((type, value) => {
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
		},
	};
});
