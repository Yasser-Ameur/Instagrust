// Mounting a page of 40 cards in one task took 200 to 350 ms on a phone class CPU (4x throttle),
// a long task in the middle of a scroll. Entries appended after the ones on screen are mounted a
// step per frame instead: two cards, about 30 ms on that CPU. Steps of six made tasks of up to
// 115 ms, and steps of four up to 280 ms when the machine was busy. Entries above the last one
// shown (kept, or loaded back above) render at once, because the page keeps its place by
// measuring them.

export const MOUNT_STEP = 2;

// How many entries of `next` to render now, given the ids rendered so far: everything up to the
// last id already shown, or one step when none of them is left. A list kept from an earlier visit
// is seeded whole instead (MountBatcher.seed).
export function renderLimit(
	shown: readonly string[],
	next: readonly string[],
	step = MOUNT_STEP
): number {
	const last = shown.at(-1);
	const at = last === undefined ? -1 : next.lastIndexOf(last);
	return at >= 0 ? at + 1 : Math.min(step, next.length);
}

// The way back renders a window around the entry that was on screen first: it starts `above`
// entries before it, moved up to a multiple of `align` (the grid's columns, so no tile changes
// column when the rest fills in), and never before the first entry. Rendering a whole kept list
// of 100 cards at once was a task of 300 to 600 ms on a 4x throttled CPU.
export function windowStart(anchor: number, above: number, align = 1): number {
	const at = Math.max(0, anchor - above);
	return at - (at % align);
}

type Schedule = (fn: () => void) => unknown;

// Grows the rendered count one step per frame until the whole list is shown. `onChange` gets each
// new count; `onDone` runs when the last step lands, so the page can go on loading.
export class MountBatcher {
	limit = 0;
	#ids: readonly string[] = [];
	#pending = false;
	#alive = true;

	constructor(
		private readonly onChange: (limit: number) => void,
		private readonly schedule: Schedule = (fn) => requestAnimationFrame(fn),
		private readonly cancel: () => void = () => {},
		private readonly onDone: () => void = () => {},
		private readonly step = MOUNT_STEP
	) {}

	get done(): boolean {
		return this.limit >= this.#ids.length;
	}

	// A list kept from an earlier visit (the way back) is shown whole in the first render, so the
	// entry that was on top is there to be put back on top. Returns the count to render; batching
	// applies only to pages that arrive while the screen is live.
	seed(next: readonly string[]): number {
		this.#ids = next;
		this.limit = next.length;
		return this.limit;
	}

	update(next: readonly string[]): void {
		this.limit = renderLimit(this.#ids.slice(0, this.limit), next, this.step);
		this.#ids = next;
		this.onChange(this.limit);
		this.#next();
	}

	dispose(): void {
		this.#alive = false;
		this.#pending = false;
		this.cancel();
	}

	#next(): void {
		if (this.done) {
			this.onDone();
			return;
		}
		if (this.#pending) return;
		this.#pending = true;
		this.schedule(() => {
			this.#pending = false;
			if (!this.#alive) return;
			this.limit = Math.min(this.#ids.length, this.limit + this.step);
			this.onChange(this.limit);
			this.#next();
		});
	}
}
