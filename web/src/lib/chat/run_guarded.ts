// Runs one action of the thread screen under its ActionGuard. A tap that falls while another
// action is in flight, or inside the quiet time after one, is ignored: that protects a double tap.
// An action the person cannot do again for free, a finished voice note or a chosen file, asks to
// wait instead: it goes as soon as the guard is free, or says so when it cannot (DECISIONS
// Revision 64).
import type { ActionGuard } from '#lib/safety/guard.ts';

export type Outcome = 'done' | 'busy' | 'failed';

// How long an action that waits will wait for the guard.
export const WAIT_MS = 30_000;
const POLL_MS = 50;

export type Pace = { now: () => number; sleep: (ms: number) => Promise<void> };
const REAL: Pace = {
	now: () => Date.now(),
	sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms))
};

// True once the guard is free, false when `maxMs` ran out first or the wait was cancelled.
export async function whenFree(
	guard: ActionGuard,
	maxMs: number = WAIT_MS,
	pace: Pace = REAL,
	signal?: AbortSignal
): Promise<boolean> {
	const stop = pace.now() + maxMs;
	if (signal?.aborted) return false;
	while (guard.locked()) {
		if (pace.now() >= stop) return false;
		await pace.sleep(POLL_MS);
		if (signal?.aborted) return false;
	}
	return true;
}

export type Hooks = {
	wait?: boolean;
	// Cancels the wait: the action never starts and the outcome is 'failed', the answer of a
	// person's own cancel.
	signal?: AbortSignal;
	start: () => void;
	fail: (e: unknown) => void;
	end: () => Promise<void> | void;
};

// 'busy' when the guard did not let the action start, 'failed' when it threw or answered false
// (a person's own cancel), else 'done'.
export async function runGuarded(
	guard: ActionGuard,
	work: () => Promise<boolean | void>,
	hooks: Hooks,
	pace: Pace = REAL
): Promise<Outcome> {
	if (hooks.wait && !(await whenFree(guard, WAIT_MS, pace, hooks.signal)))
		return hooks.signal?.aborted ? 'failed' : 'busy';
	if (!guard.begin()) return 'busy';
	hooks.start();
	let outcome: Outcome = 'done';
	try {
		if ((await work()) === false) outcome = 'failed';
	} catch (e) {
		hooks.fail(e);
		outcome = 'failed';
	} finally {
		guard.end();
		await hooks.end();
	}
	return outcome;
}
