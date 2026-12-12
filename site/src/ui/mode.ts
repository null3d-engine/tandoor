// The day and night switch at the right of the top bar, before GitHub. One
// button cycles System, Day and Night; System follows the device's colour
// setting. The choice is saved, and the switch reports the scene it asks for.

export type ModeChoice = "system" | "day" | "night";
export type ModeTarget = "day" | "night";

const KEY = "tandoor-site:mode";
const ORDER: readonly ModeChoice[] = ["system", "day", "night"];
const LABELS: Record<ModeChoice, string> = {
	system: "System",
	day: "Day",
	night: "Night",
};

const RAYS =
	"M10 2.5v2M10 15.5v2M2.5 10h2M15.5 10h2M4.7 4.7l1.4 1.4M13.9 13.9l1.4 1.4M15.3 4.7l-1.4 1.4M6.1 13.9l-1.4 1.4";
const icon = (body: string) =>
	`<svg viewBox="0 0 20 20" aria-hidden="true">${body}</svg>`;
const ICONS: Record<ModeChoice, string> = {
	system: icon(
		`<circle cx="10" cy="10" r="3.2"/><path class="fill" d="M10 6.8a3.2 3.2 0 0 1 0 6.4z"/><path d="${RAYS}"/>`,
	),
	day: icon(`<circle cx="10" cy="10" r="3.2"/><path d="${RAYS}"/>`),
	night: icon('<path d="M16.2 11.7A6.8 6.8 0 0 1 8.3 3.8a6.8 6.8 0 1 0 7.9 7.9z"/>'),
};

function saved(): ModeChoice {
	try {
		const value = localStorage.getItem(KEY);
		if (value === "day" || value === "night") return value;
	} catch {
		// A visitor who blocks storage gets the device setting.
	}
	return "system";
}

function save(choice: ModeChoice): void {
	try {
		if (choice === "system") localStorage.removeItem(KEY);
		else localStorage.setItem(KEY, choice);
	} catch {
		// The choice holds for this visit when storage is unavailable.
	}
}

export interface ModeSwitch {
	target: () => ModeTarget;
	reduced: () => boolean;
}

/**
 * Mounts the cycle on a button and calls `notify` with the scene's mode
 * whenever the resolved day or night changes.
 */
export function createModeSwitch(
	button: HTMLButtonElement,
	notify: (target: ModeTarget, reduced: boolean) => void,
): ModeSwitch {
	let choice = saved();
	const dark = matchMedia("(prefers-color-scheme: dark)");
	const motion = matchMedia("(prefers-reduced-motion: reduce)");
	const resolve = (): ModeTarget =>
		choice === "system" ? (dark.matches ? "night" : "day") : choice;
	let target = resolve();

	function render(): void {
		const next = ORDER[(ORDER.indexOf(choice) + 1) % ORDER.length];
		const name =
			choice === "system"
				? `System (${target === "night" ? "Night" : "Day"})`
				: LABELS[choice];
		button.innerHTML = ICONS[choice];
		button.setAttribute(
			"aria-label",
			`Colour mode: ${name}. Switch to ${LABELS[next]}`,
		);
		button.title = `Colour mode: ${name}`;
		document.documentElement.dataset.mode = target;
		document.documentElement.dataset.modeChoice = choice;
	}

	function changed(): void {
		const next = resolve();
		const differs = next !== target;
		target = next;
		render();
		if (differs) notify(target, motion.matches);
	}

	button.addEventListener("click", () => {
		choice = ORDER[(ORDER.indexOf(choice) + 1) % ORDER.length];
		save(choice);
		changed();
	});

	dark.addEventListener("change", () => {
		if (choice === "system") changed();
	});

	render();
	return {
		target: () => target,
		reduced: () => motion.matches,
	};
}
