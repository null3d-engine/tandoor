import { createEngine, EngineError } from "@null3d/engine";
import "@fontsource/inter/latin-400.css";
import "@fontsource/inter/latin-500.css";
import "@fontsource/inter/latin-600.css";
import "@fontsource/space-grotesk/latin-400.css";
import "@fontsource/space-grotesk/latin-500.css";
import "@fontsource/space-grotesk/latin-600.css";
import "@fontsource/space-grotesk/latin-700.css";
import "@fontsource/ibm-plex-mono/latin-400.css";
import "@fontsource/ibm-plex-mono/latin-500.css";
import "./page.css";
import { createControls } from "./ui/controls";
import { createModeSwitch } from "./ui/mode";

function required<T extends Element>(id: string): T {
	const element = document.getElementById(id);
	if (!element) throw new Error(`The page has no #${id} element.`);
	return element as unknown as T;
}

const canvas = required<HTMLCanvasElement>("scene");
const mount = required<HTMLElement>("controls");
const status = required<HTMLElement>("status");
const fallback = required<HTMLElement>("fallback");
const modeButton = required<HTMLButtonElement>("mode");
/** The most the page waits for the night map before it shows the scene anyway. */
const NIGHT_WAIT_MS = 20_000;

let engine: Awaited<ReturnType<typeof createEngine>> | undefined;

const mode = createModeSwitch(modeButton, (target, reduced) => {
	engine?.postToSketch("mode", { target, reduced });
});

const probe = new URLSearchParams(location.search).has("probe");

interface MapMetadata {
	width?: unknown;
	height?: unknown;
	encoding?: unknown;
}

function atlasLabel(meta: MapMetadata): string | null {
	const { width, height } = meta;
	if (typeof width !== "number" || typeof height !== "number" || width < 1 || height < 1) {
		return null;
	}
	return width === height ? `${width}²` : `${width}×${height}`;
}

async function loadFooterSizes(): Promise<void> {
	const base = `${import.meta.env.BASE_URL}demo/`;
	try {
		const config = (await (await fetch(`${base}demo.json`)).json()) as {
			lightMap?: unknown;
			nightLightMap?: unknown;
		};
		const read = async (name: unknown): Promise<MapMetadata | null> => {
			if (typeof name !== "string" || !name) return null;
			const response = await fetch(`${base}${name}`);
			if (!response.ok) return null;
			return (await response.json()) as MapMetadata;
		};
		const [day, night] = await Promise.all([
			read(config.lightMap),
			read(config.nightLightMap),
		]);
		const dayLine = document.querySelector<HTMLElement>('[data-meta="day"]');
		const nightLine = document.querySelector<HTMLElement>('[data-meta="night"]');
		const dayLabel = day ? atlasLabel(day) : null;
		const nightLabel = night ? atlasLabel(night) : null;
		if (dayLine && dayLabel) dayLine.textContent = `${dayLabel} day`;
		if (nightLine && nightLabel) {
			const encoding =
				night && typeof night.encoding === "string" ? night.encoding : "rgb8";
			nightLine.textContent = `${nightLabel} night ${encoding} light maps`;
		}
	} catch {
		// The static values stand in when the manifests cannot be read.
	}
}

void loadFooterSizes();

canvas.addEventListener(
	"wheel",
	(event) => {
		event.preventDefault();
		engine?.postToSketch("zoom", -event.deltaY * 0.0015);
	},
	{ passive: false },
);

createControls({
	mount,
	onReset() {
		engine?.postToSketch("reset");
	},
});

async function start(): Promise<void> {
	try {
		const runtime = await createEngine({
			canvas,
			sketch: new URL("./sketch.ts", import.meta.url),
			// The room is small and static, so it takes the engine's best
			// picture: four-sample MSAA, the full screen ratio up to two, and
			// the densest preset the GPU path allows.
			preset: "ultra",
			antialias: "msaa",
			maxPixelRatio: 2,
			sketchData: { base: `${import.meta.env.BASE_URL}demo/`, probe },
			onProgress: (progressStage) => {
				if (progressStage === "sketch") {
					status.textContent = "Starting the scene…";
				}
			},
		});
		engine = runtime;
		let settleNight: (ready: boolean) => void = () => undefined;
		const nightReady = new Promise<boolean>((resolve) => {
			settleNight = resolve;
		});
		runtime.onSketchMessage((name, data) => {
			if (name === "night-ready") settleNight(true);
			else if (name === "night-failed") settleNight(false);
			else if (name === "camera" && Array.isArray(data)) {
				(window as Window & { __camera?: number[] }).__camera =
					data as number[];
			}
		});
		await runtime.firstFrame;
		status.textContent = "Finishing the room…";
		await runtime.settled;
		if (mode.target() === "night") {
			// The canvas stays hidden until the night map has replaced the day
			// map, so a dark device's first live frame is the night room.
			runtime.postToSketch("mode", { target: "night", reduced: true });
			const nightTimer = window.setTimeout(
				() => settleNight(false),
				NIGHT_WAIT_MS,
			);
			await nightReady;
			clearTimeout(nightTimer);
		} else {
			runtime.postToSketch("preload");
			runtime.postToSketch("mode", {
				target: "day",
				reduced: mode.reduced(),
			});
		}
		document.body.classList.add("first-live", "is-live");
		modeButton.hidden = false;
		status.textContent = "";
	} catch (error) {
		document.body.classList.add("is-failed");
		modeButton.hidden = true;
		fallback.hidden = false;
		fallback.textContent =
			error instanceof EngineError
				? `This browser cannot show the live scene (${error.code}). The picture behind this message is a still of the same room.`
				: "This browser cannot show the live scene. The picture behind this message is a still of the same room.";
		status.textContent = "";
		console.error(error);
	}
}

void start();
