// The guard of a list with an action on every row: while one call runs, and for half a second
// after it, taps are ignored, and after a 429 for the wait the server gave. The same rule, and the
// same words, as safety/guard.ts, which the lists of the safety screens use. It is written out
// here so the moderators' screens reach no module those screens share, and the chunks of the
// build stay as they were (web/test/route_budget.json); guard.test.ts holds the two equal.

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

	// Starts a call; false when taps are being ignored.
	begin(): boolean {
		if (this.locked()) return false;
		this.inFlight = true;
		return true;
	}

	// Ends the call and starts the quiet time, or a longer one given by a 429.
	end(holdMs: number = 0): void {
		this.inFlight = false;
		this.until = this.now() + Math.max(QUIET_MS, holdMs);
	}
}
