// The guard of a list with an action on every row. While one action is in flight, and for a short
// time after it settles, every row ignores taps: a second tap at the same point (a double tap, or
// a finger that lands twice) then cannot reach a different row, or the same row's next control,
// however the list changed under it. After a 429 the guard also holds for the wait the server gave.

export const QUIET_MS = 500;

export class ActionGuard {
	private inFlight = false;
	private until = -Infinity;

	constructor(private readonly now: () => number = Date.now) {}

	// True while taps are ignored.
	locked(): boolean {
		return this.inFlight || this.now() < this.until;
	}

	// Milliseconds until taps work again, 0 when they already do, Infinity while a call runs.
	remaining(): number {
		return this.inFlight ? Infinity : Math.max(0, this.until - this.now());
	}

	// Starts an action; false when taps are being ignored.
	begin(): boolean {
		if (this.locked()) return false;
		this.inFlight = true;
		return true;
	}

	// Ends the action and starts the quiet time, or a longer one given by a 429.
	end(holdMs: number = 0): void {
		this.inFlight = false;
		this.until = this.now() + Math.max(QUIET_MS, holdMs);
	}
}
