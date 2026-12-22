import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import { retryWhenOnline } from '#lib/back_online.ts';

// A signed in screen that failed to reach the server says so with Try again. When the device comes
// back online it tries once by itself, so the reader is not left on the failure; a failure again
// waits for Try again or the next return of the connection, never a loop.

type Listener = () => void;

function fakeWindow() {
	const listeners = new Set<Listener>();
	return {
		addEventListener(_type: 'online', fn: Listener) {
			listeners.add(fn);
		},
		removeEventListener(_type: 'online', fn: Listener) {
			listeners.delete(fn);
		},
		online() {
			for (const fn of [...listeners]) fn();
		},
		count: () => listeners.size
	};
}

describe('trying again when the connection comes back', () => {
	it('tries once on each return of the connection while a failure shows', () => {
		const win = fakeWindow();
		const retry = vi.fn();
		let failed = true;
		const stop = retryWhenOnline(win, () => failed, retry);
		win.online();
		expect(retry).toHaveBeenCalledTimes(1);
		win.online();
		expect(retry).toHaveBeenCalledTimes(2);
		failed = false;
		win.online();
		expect(retry).toHaveBeenCalledTimes(2);
		stop();
		expect(win.count()).toBe(0);
	});

	it('does not try again by itself after a retry that fails', () => {
		const win = fakeWindow();
		const retry = vi.fn();
		retryWhenOnline(win, () => true, retry);
		win.online();
		expect(retry).toHaveBeenCalledTimes(1);
	});

	it('is what the signed in pages do with their failure', () => {
		const shell = readFileSync(new URL('../routes/(app)/+layout.svelte', import.meta.url), 'utf8');
		expect(shell).toMatch(/retryWhenOnline\(window, \(\) => failure !== null, check\)/);
		expect(shell).toContain('Try again');
	});
});
