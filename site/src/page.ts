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
import { createControls, type CameraMode } from "./ui/controls";

function required<T extends Element>(id: string): T {
	const element = document.getElementById(id);
	if (!element) throw new Error(`The page has no #${id} element.`);
	return element as unknown as T;
}

const canvas = required<HTMLCanvasElement>("scene");
const overlay = required<HTMLElement>("overlay");
const topbar = required<HTMLElement>("topbar");
const guide = required<HTMLElement>("guide");
const modeLabel = required<HTMLElement>("mode-label");
const mount = required<HTMLElement>("controls");
const status = required<HTMLElement>("status");
const fallback = required<HTMLElement>("fallback");

let mode: CameraMode = "walk";
let engine: Awaited<ReturnType<typeof createEngine>> | undefined;

createControls({
	mount,
	overlay,
	topbar,
	guide,
	modeLabel,
	initialMode: mode,
	onCamera(next) {
		mode = next;
		if (next === "fly" && document.pointerLockElement) {
			document.exitPointerLock();
		}
		engine?.postToSketch("camera", next);
	},
	onReset() {
		engine?.postToSketch("reset");
	},
});

canvas.addEventListener("click", () => {
	// The fly camera steers from the pointer's place, so it takes no lock.
	if (mode !== "walk") return;
	// Browsers lock the pointer only during a user action. A refused lock is
	// harmless: a drag still turns the view.
	engine?.requestPointerLock().catch(() => undefined);
});

document.addEventListener("pointerlockchange", () => {
	document.body.classList.toggle(
		"is-locked",
		document.pointerLockElement === canvas,
	);
});

async function start(): Promise<void> {
	try {
		engine = await createEngine({
			canvas,
			sketch: new URL("./sketch.ts", import.meta.url),
			sketchData: { base: `${import.meta.env.BASE_URL}demo/` },
			onProgress: (progressStage) => {
				if (progressStage === "sketch") {
					status.textContent = "Starting the scene…";
				}
			},
		});
		await engine.firstFrame;
		status.textContent = "Finishing the room…";
		await engine.settled;
		document.body.classList.add("is-live");
		status.textContent = "";
	} catch (error) {
		document.body.classList.add("is-failed");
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
