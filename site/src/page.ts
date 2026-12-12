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
const card = required<HTMLElement>("overlay-text");
const hide = required<HTMLButtonElement>("hide-text");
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

hide.addEventListener("click", () => {
	const hidden = !card.hidden;
	card.hidden = hidden;
	hide.setAttribute("aria-expanded", String(!hidden));
	const label = hidden ? "Show text" : "Hide text";
	hide.setAttribute("aria-label", label);
	hide.title = label;
});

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
			sketchData: { base: `${import.meta.env.BASE_URL}demo/` },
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
		runtime.onSketchMessage((name) => {
			if (name === "night-ready") settleNight(true);
			else if (name === "night-failed") settleNight(false);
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
