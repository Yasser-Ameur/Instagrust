// The stop of the upkeep, counted at the network: once stop() is called the round under way makes
// no request beyond the one already in flight, and nothing starts after stop() has answered. A
// closed store alone would not do this (reads still work), so the stopped flag is held by its
// own requests.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { world } from './chat-fakes.ts';
import { certifyDevice, registerDevice, startCertificateUpkeep } from './device.ts';
import { openStore } from './store.ts';
import { startChatUpkeep } from './upkeep.ts';

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

// Until the page has made no request for a while: the round under way has ended.
async function quiet(seen: string[]): Promise<void> {
	for (let last = -1; last !== seen.length;) {
		last = seen.length;
		await wait(200);
	}
}

async function ready() {
	const w = await world();
	const store = await openStore(w.user);
	const base = { userId: w.user, module: w.module, name: 'Mine' };
	await registerDevice(store, base);
	await certifyDevice(store, base);
	const io = { ...base, stepUp: async () => null, showKit: async () => true };
	// Every request of the page, the fake server's own routes and the others alike.
	const seen: string[] = [];
	const inner = globalThis.fetch;
	vi.stubGlobal('fetch', (input: string, init?: RequestInit) => {
		seen.push(`${init?.method ?? 'GET'} ${input}`);
		return inner(input, init);
	});
	return { w, io, seen };
}

// Holds the first request that matches, and says when it has arrived.
function stallAt(w: Awaited<ReturnType<typeof ready>>['w'], method: string, path: RegExp) {
	let release: () => void = () => {};
	let reached: () => void = () => {};
	const held = new Promise<void>((r) => (release = r));
	const arrived = new Promise<void>((r) => (reached = r));
	let first = true;
	w.server.beforeAnswer = async (m, p) => {
		if (first && m === method && path.test(p)) {
			first = false;
			reached();
			await held;
		}
	};
	return { release, arrived };
}

// Stops while `stall` holds a request, lets it go, and checks that no request follows it.
async function stopWhileHeld(
	upkeep: { stop(): Promise<void> },
	stall: ReturnType<typeof stallAt>,
	seen: string[]
) {
	await stall.arrived;
	const atStop = seen.length;
	let resolved = false;
	const stopping = upkeep.stop().then(() => (resolved = true));
	await wait(30);
	expect(resolved).toBe(false);
	stall.release();
	await stopping;
	expect(seen.slice(atStop)).toEqual([]);
	const atResolve = seen.length;
	await wait(150);
	expect(seen.length).toBe(atResolve);
}

describe('the stopped flag of the chat upkeep', () => {
	it('makes no request after the rotation check when stopped during it', async () => {
		const { w, io, seen } = await ready();
		const stall = stallAt(w, 'GET', /^\/users\/\d+\/devices$/);
		await stopWhileHeld(startChatUpkeep(io), stall, seen);
	});

	it('makes no request after the renewal when stopped during it', async () => {
		const { w, io, seen } = await ready();
		w.server.devices[0].expires_at_ms = Date.now() + 3 * 86_400_000;
		w.server.devices[0].issued_at_ms = Date.now() - 11 * 86_400_000;
		const stall = stallAt(w, 'PUT', /^\/devices\/\d+\/certificate$/);
		await stopWhileHeld(startChatUpkeep(io), stall, seen);
	});

	it('makes no request when stopped at once, before the round has opened its store', async () => {
		const { io, seen } = await ready();
		const upkeep = startChatUpkeep(io);
		await upkeep.stop();
		expect(seen).toEqual([]);
		await wait(100);
		expect(seen).toEqual([]);
	});

	it('answers a stock report only after its upload, and makes no request after that', async () => {
		const { w, io, seen } = await ready();
		// A first upkeep stocks the server, so the next one's own round has nothing to upload.
		const first = startChatUpkeep(io);
		await quiet(seen);
		await first.stop();
		const again = startChatUpkeep(io);
		await quiet(seen);
		w.server.oneTime = 3;
		const stall = stallAt(w, 'POST', /\/key-packages$/);
		void again.reportStock(3).catch(() => {});
		await stopWhileHeld(again, stall, seen);
	});

	it('opens no store for a stock report that arrives after the stop', async () => {
		const { io, seen } = await ready();
		const upkeep = startChatUpkeep(io);
		await upkeep.stop();
		const before = seen.length;
		await expect(upkeep.reportStock(3)).rejects.toThrow();
		await wait(50);
		expect(seen.length).toBe(before);
	});

	it('runs no round after the stop, whatever the clock does', async () => {
		vi.useFakeTimers();
		const run = vi.fn(async () => {});
		const stop = startCertificateUpkeep(run, 1000);
		expect(run).toHaveBeenCalledTimes(1);
		await stop();
		await vi.advanceTimersByTimeAsync(5000);
		expect(run).toHaveBeenCalledTimes(1);
	});
});
