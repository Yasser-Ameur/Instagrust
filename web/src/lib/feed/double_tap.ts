// Tells a double tap from two taps far apart. Two taps count when the second comes within
// WINDOW_MS of the first and within SLOP px of where it landed; a third tap starts afresh, so a
// triple tap likes once, not twice.

export const WINDOW_MS = 300;
export const SLOP = 30;

export class DoubleTap {
	private last: { x: number; y: number; at: number } | null = null;

	// True when this tap completes a double tap.
	tap(x: number, y: number, at: number): boolean {
		const prev = this.last;
		if (prev && at - prev.at <= WINDOW_MS && Math.hypot(x - prev.x, y - prev.y) <= SLOP) {
			this.last = null;
			return true;
		}
		this.last = { x, y, at };
		return false;
	}

	reset(): void {
		this.last = null;
	}
}
