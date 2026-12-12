import "./controls.css";

export type CameraMode = "walk" | "fly";

export interface ControlsOptions {
	mount: HTMLElement;
	overlay: HTMLElement;
	topbar: HTMLElement;
	guide: HTMLElement;
	modeLabel: HTMLElement;
	initialMode: CameraMode;
	onCamera: (mode: CameraMode) => void;
	onReset: () => void;
}

export interface Controls {
	readonly overlayHidden: boolean;
	setOverlayHidden(hidden: boolean): void;
}

const MODES: Record<
	CameraMode,
	{ label: string; hint: Array<[string, string]>; guide: Array<string | string[]> }
> = {
	walk: {
		label: "First person",
		hint: [
			["W A S D", "move"],
			["R F", "rise"],
			["Esc", "release"],
		],
		guide: [
			"Click the scene to look with the mouse. ",
			["W", "A", "S", "D"],
			" moves, ",
			["R", "F"],
			" rises and falls, and ",
			["Esc"],
			" releases the mouse.",
		],
	},
	fly: {
		label: "Fly",
		hint: [
			["W A S D", "move"],
			["R F", "rise"],
			["Q E", "roll"],
		],
		guide: [
			"Move the pointer to look. ",
			["W", "A", "S", "D"],
			" moves, ",
			["R", "F"],
			" rises and falls, and ",
			["Q", "E"],
			" rolls.",
		],
	},
};

const TOUCH_HINT: ReadonlyArray<readonly [string, string]> = [
	["1 finger", "look + walk"],
	["2 fingers", "look + back"],
];

const TOUCH_GUIDE: Array<string> = [
	"One finger looks around and walks forward. Two fingers look around and walk back.",
];

const ICONS = {
	eye: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M1 8s2.5-4.5 7-4.5S15 8 15 8s-2.5 4.5-7 4.5S1 8 1 8Z" fill="none" stroke="currentColor" stroke-width="1.4"/><circle cx="8" cy="8" r="2" fill="currentColor"/></svg>',
	eyeOff:
		'<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2 3l12 10M6.2 4a8.6 8.6 0 0 1 1.8-.2c4.5 0 7 4.2 7 4.2a13 13 0 0 1-2.4 3M10.2 12a8 8 0 0 1-2.2.3C3.5 12.3 1 8 1 8a13 13 0 0 1 2.7-3.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>',
	reset:
		'<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.2 6.2A5.2 5.2 0 1 1 3 9.6M3.2 6.2V2.8M3.2 6.2h3.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
	fullscreen:
		'<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2 6V2h4M10 2h4v4M14 10v4h-4M6 14H2v-4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
	docs: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 2h7l3 3v9H3V2Zm7 0v3h3M5.5 8h5M5.5 10.5h5" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/></svg>',
	leaveFullscreen:
		'<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 2v4H2M14 6h-4V2M10 14v-4h4M2 10h4v4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
};

function button(className: string, label: string, icon: string): HTMLButtonElement {
	const element = document.createElement("button");
	element.className = className;
	element.type = "button";
	element.setAttribute("aria-label", label);
	element.title = label;
	element.innerHTML = icon;
	return element;
}

function keys(codes: string[]): HTMLElement {
	const fragment = document.createElement("span");
	fragment.className = "demo-controls__keys";
	for (const code of codes) {
		const key = document.createElement("kbd");
		key.textContent = code;
		fragment.append(key);
	}
	return fragment;
}

function guideContent(parts: Array<string | string[]>): DocumentFragment {
	const fragment = document.createDocumentFragment();
	for (const part of parts) {
		if (typeof part === "string") fragment.append(part);
		else fragment.append(keys(part));
	}
	return fragment;
}

/**
 * The bottom-right controls. The panel owns the camera switch, the key hint and
 * the icon buttons, so the layout can be matched to another page without
 * touching the scene code.
 */
export function createControls({
	mount,
	overlay,
	topbar,
	guide,
	modeLabel,
	initialMode,
	onCamera,
	onReset,
}: ControlsOptions): Controls {
	const panel = document.createElement("section");
	panel.className = "demo-controls";
	panel.setAttribute("aria-label", "Demo controls");

	const camera = document.createElement("div");
	camera.className = "demo-controls__camera";
	const cameraLabel = document.createElement("span");
	cameraLabel.className = "demo-controls__camera-label";
	cameraLabel.textContent = "Camera";
	const segments = document.createElement("div");
	segments.className = "demo-controls__segments";
	segments.setAttribute("role", "group");
	segments.setAttribute("aria-label", "Camera mode");
	const modeButtons = new Map<CameraMode, HTMLButtonElement>();
	for (const mode of Object.keys(MODES) as CameraMode[]) {
		const element = document.createElement("button");
		element.type = "button";
		element.className = "demo-controls__segment";
		element.textContent = mode === "walk" ? "Walk" : "Fly";
		element.addEventListener("click", () => setMode(mode));
		segments.append(element);
		modeButtons.set(mode, element);
	}
	camera.append(cameraLabel, segments);

	const row = document.createElement("div");
	row.className = "demo-controls__row";
	const hint = document.createElement("p");
	hint.className = "demo-controls__hint";
	hint.setAttribute("aria-hidden", "true");
	const textButton = button(
		"demo-controls__icon",
		"Text overlay",
		ICONS.eye,
	);
	textButton.setAttribute(
		"aria-controls",
		`${overlay.id || "overlay"} ${topbar.id || "topbar"}`,
	);
	textButton.dataset.action = "text";
	const docsLink = document.createElement("a");
	docsLink.className = "demo-controls__icon";
	docsLink.href = "./overview.html";
	docsLink.setAttribute("aria-label", "Documentation");
	docsLink.title = "Documentation";
	docsLink.innerHTML = ICONS.docs;
	const resetButton = button("demo-controls__icon", "Reset the camera", ICONS.reset);
	resetButton.dataset.action = "reset";
	const fullscreenButton = button(
		"demo-controls__icon",
		"Enter fullscreen",
		ICONS.fullscreen,
	);
	fullscreenButton.dataset.action = "fullscreen";
	row.append(hint, docsLink, textButton, resetButton, fullscreenButton);

	panel.append(camera, row);
	mount.append(panel);

	let hidden = false;
	let mode: CameraMode = initialMode;
	const coarse = window.matchMedia("(pointer: coarse)");

	function renderHint(): void {
		// A touch screen with the walk camera has no click, key or pointer lock.
		const touch = coarse.matches && mode === "walk";
		const rows = touch ? TOUCH_HINT : MODES[mode].hint;
		const guideParts = touch ? TOUCH_GUIDE : MODES[mode].guide;
		hint.replaceChildren();
		rows.forEach(([codes, action], index) => {
			if (index > 0) hint.append(document.createTextNode("·"));
			const pair = document.createElement("span");
			pair.className = "demo-controls__pair";
			const key = document.createElement("kbd");
			key.textContent = codes;
			pair.append(key, document.createTextNode(action));
			hint.append(pair);
		});
		guide.replaceChildren(guideContent(guideParts));
		modeLabel.textContent = MODES[mode].label;
	}

	const topbarLinks = topbar.querySelectorAll("a");

	function renderOverlay(): void {
		textButton.innerHTML = hidden ? ICONS.eyeOff : ICONS.eye;
		textButton.setAttribute("aria-expanded", String(!hidden));
		textButton.title = hidden ? "Show text" : "Hide text";
		for (const element of [overlay, topbar]) {
			element.inert = hidden;
			element.setAttribute("aria-hidden", String(hidden));
		}
		for (const link of topbarLinks) link.tabIndex = hidden ? -1 : 0;
		document.body.classList.toggle("overlay-hidden", hidden);
	}

	function setOverlayHidden(value: boolean): void {
		if (hidden === value) return;
		hidden = value;
		renderOverlay();
	}

	function setMode(value: CameraMode): void {
		if (mode === value) return;
		mode = value;
		for (const [name, element] of modeButtons) {
			const active = name === mode;
			element.classList.toggle("is-active", active);
			element.setAttribute("aria-pressed", String(active));
		}
		renderHint();
		onCamera(mode);
	}

	function updateFullscreen(): void {
		const active = document.fullscreenElement !== null;
		fullscreenButton.innerHTML = active ? ICONS.leaveFullscreen : ICONS.fullscreen;
		const label = active ? "Leave fullscreen" : "Enter fullscreen";
		fullscreenButton.setAttribute("aria-label", label);
		fullscreenButton.title = label;
	}

	textButton.addEventListener("click", () => setOverlayHidden(!hidden));
	resetButton.addEventListener("click", onReset);
	fullscreenButton.addEventListener("click", () => {
		if (document.fullscreenElement) {
			document.exitFullscreen().catch(() => undefined);
		} else {
			document.documentElement.requestFullscreen().catch(() => undefined);
		}
	});
	document.addEventListener("fullscreenchange", updateFullscreen);
	coarse.addEventListener("change", renderHint);

	renderHint();
	for (const [name, element] of modeButtons) {
		const active = name === initialMode;
		element.classList.toggle("is-active", active);
		element.setAttribute("aria-pressed", String(active));
	}
	renderOverlay();
	updateFullscreen();

	return {
		get overlayHidden() {
			return hidden;
		},
		setOverlayHidden,
	};
}
