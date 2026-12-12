import "./controls.css";

export interface ControlsOptions {
	mount: HTMLElement;
	onReset: () => void;
}

const ICONS = {
	reset:
		'<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.2 6.2A5.2 5.2 0 1 1 3 9.6M3.2 6.2V2.8M3.2 6.2h3.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
	fullscreen:
		'<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2 6V2h4M10 2h4v4M14 10v4h-4M6 14H2v-4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
	leaveFullscreen:
		'<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 2v4H2M14 6h-4V2M10 14v-4h4M2 10h4v4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
};

function button(label: string, icon: string): HTMLButtonElement {
	const element = document.createElement("button");
	element.className = "demo-controls__icon";
	element.type = "button";
	element.setAttribute("aria-label", label);
	element.title = label;
	element.innerHTML = icon;
	return element;
}

/**
 * The bottom-right controls: reset the view and fullscreen. The page keeps the
 * overlay text and the documentation link at the top.
 */
export function createControls({ mount, onReset }: ControlsOptions): void {
	const panel = document.createElement("div");
	panel.className = "demo-controls";
	panel.setAttribute("role", "group");
	panel.setAttribute("aria-label", "Demo controls");

	const bar = document.createElement("p");
	bar.className = "demo-controls__bar";
	const key = (text: string) => {
		const span = document.createElement("span");
		span.className = "key";
		span.textContent = text;
		return span;
	};
	const dot = () => {
		const span = document.createElement("span");
		span.className = "dot";
		span.textContent = "·";
		return span;
	};
	const action = (text: string) => document.createTextNode(text);
	bar.append(key("W A S D"), action("move"), dot(), key("R F"), action("lift"));

	const reset = button("Reset the view", ICONS.reset);
	reset.dataset.action = "reset";
	const fullscreen = button("Enter fullscreen", ICONS.fullscreen);
	fullscreen.dataset.action = "fullscreen";
	panel.append(bar, reset, fullscreen);
	mount.append(panel);

	function updateFullscreen(): void {
		const active = document.fullscreenElement !== null;
		fullscreen.innerHTML = active ? ICONS.leaveFullscreen : ICONS.fullscreen;
		const label = active ? "Leave fullscreen" : "Enter fullscreen";
		fullscreen.setAttribute("aria-label", label);
		fullscreen.title = label;
	}

	reset.addEventListener("click", onReset);
	fullscreen.addEventListener("click", () => {
		if (document.fullscreenElement) {
			document.exitFullscreen().catch(() => undefined);
		} else {
			document.documentElement.requestFullscreen().catch(() => undefined);
		}
	});
	document.addEventListener("fullscreenchange", updateFullscreen);
	updateFullscreen();
}
