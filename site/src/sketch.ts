import { defineSketch } from "@null3d/engine";
import { createFirstPersonControls, createFlyControls } from "@null3d/controls";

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
	const { scene, assets, post, data, page } = ctx;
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

	const start = {
		position: [...config.camera.position] as [number, number, number],
		target: [...config.camera.target] as [number, number, number],
	};
	const walk = createFirstPersonControls(ctx, camera, {
		movementSpeed: 2.2,
		lookSpeed: 0.06,
		pointerSpeed: 1,
	});
	const fly = createFlyControls(ctx, camera, {
		movementSpeed: 2.6,
		rollSpeed: Math.PI / 24,
	});
	let active: { update(dt: number): boolean } = walk;

	page.onMessage((type, value) => {
		if (type === "reset") {
			camera.setPosition(...start.position);
			camera.lookAt(...start.target);
		} else if (type === "camera") {
			active = value === "fly" ? fly : walk;
		}
	});

	return {
		onUpdate(dt) {
			active.update(dt);
		},
	};
});
