// Key package upkeep (DESIGN 4.10.5, DECISIONS Revision 47): 100 one-time packages and one
// last-resort package on the server, a refill when the stock falls below 20, the last-resort
// package replaced before its lifetime ends. The private halves are saved before the packages
// leave, and two tabs refilling at once never lose them.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { clientState, world } from './chat-fakes.ts';
import { certifyDevice, registerDevice } from './device.ts';
import {
	KEY_PACKAGE_LOW,
	KEY_PACKAGE_STOCK,
	LAST_RESORT_RENEW_MS,
	MLS_STATE,
	upkeepKeyPackages
} from './keypackages.ts';
import { openStore, type ChatStore } from './store.ts';

afterEach(() => vi.unstubAllGlobals());

async function active() {
	const w = await world();
	const store = await openStore(w.user);
	const base = { userId: w.user, module: w.module, name: 'Mine' };
	const record = await registerDevice(store, base);
	await certifyDevice(store, base);
	const io = { userId: w.user, deviceId: record.deviceId, module: w.module };
	return { w, store, io };
}

async function made(store: ChatStore): Promise<string[]> {
	const bytes = await store.get(MLS_STATE);
	return bytes ? clientState(bytes).made : [];
}

describe('key package upkeep', () => {
	it('uploads 100 one-time packages and a last-resort package for a new device', async () => {
		const { w, io, store } = await active();
		const result = await upkeepKeyPackages(store, io);
		expect(result).toMatchObject({ uploaded: KEY_PACKAGE_STOCK, lastResort: true });
		expect(KEY_PACKAGE_STOCK).toBe(100);
		expect(w.server.oneTime).toBe(100);
		expect(w.server.hasLastResort).toBe(true);
		expect(w.server.uploads[0].key_packages).toHaveLength(100);
		expect(w.server.uploads[0].last_resort).not.toBeNull();
	});

	it('leaves a stock of 20 alone and refills a stock of 19 up to 100', async () => {
		const { w, io, store } = await active();
		await upkeepKeyPackages(store, io);
		w.server.oneTime = KEY_PACKAGE_LOW;
		const uploads = w.server.uploads.length;
		await expect(upkeepKeyPackages(store, io)).resolves.toMatchObject({ uploaded: 0 });
		expect(w.server.uploads).toHaveLength(uploads);
		w.server.oneTime = KEY_PACKAGE_LOW - 1;
		await expect(upkeepKeyPackages(store, io)).resolves.toMatchObject({ uploaded: 81 });
		expect(w.server.oneTime).toBe(100);
		expect(w.server.uploads.at(-1)!.last_resort).toBeNull();
	});

	it('uses the count the server reported on connecting, and asks no count then', async () => {
		const { w, io, store } = await active();
		await upkeepKeyPackages(store, io);
		const counts = w.server.count('GET', `/devices/${io.deviceId}/key-packages/count`);
		w.server.oneTime = 5;
		await upkeepKeyPackages(store, io, { reported: 5 });
		expect(w.server.count('GET', `/devices/${io.deviceId}/key-packages/count`)).toBe(counts);
		expect(w.server.oneTime).toBe(100);
	});

	it('saves the private halves before any package is uploaded', async () => {
		const { w, io, store } = await active();
		let savedBefore = 0;
		w.server.beforeAnswer = async (method, path) => {
			if (method === 'POST' && path.endsWith('/key-packages'))
				savedBefore = (await made(store)).length;
		};
		await upkeepKeyPackages(store, io);
		expect(savedBefore).toBe(101);
	});

	it('replaces the last-resort package once it is older than its renewal age', async () => {
		let now = 1_800_000_000_000;
		const { w, io, store } = await active();
		await upkeepKeyPackages(store, { ...io, now: () => now });
		const uploads = w.server.uploads.length;
		now += LAST_RESORT_RENEW_MS - 1000;
		await upkeepKeyPackages(store, { ...io, now: () => now });
		expect(w.server.uploads).toHaveLength(uploads);
		now += 2000;
		const result = await upkeepKeyPackages(store, { ...io, now: () => now });
		expect(result.lastResort).toBe(true);
		expect(w.server.uploads.at(-1)!.last_resort).not.toBeNull();
		// The server refuses an upload with no one-time package, so one goes with the new last resort.
		expect(w.server.uploads.at(-1)!.key_packages).toHaveLength(1);
	});

	it('replaces the last-resort package well inside the 84 days a package lives', async () => {
		const DAY = 86_400_000;
		expect(LAST_RESORT_RENEW_MS).toBe(56 * DAY);
		let now = 1_800_000_000_000;
		const { w, io, store } = await active();
		await upkeepKeyPackages(store, { ...io, now: () => now });
		const uploads = w.server.uploads.length;
		now += 70 * DAY;
		const result = await upkeepKeyPackages(store, { ...io, now: () => now });
		expect(result.lastResort).toBe(true);
		expect(w.server.uploads).toHaveLength(uploads + 1);
	});

	it('uploads a last-resort package the server lost, whatever its age', async () => {
		const { w, io, store } = await active();
		await upkeepKeyPackages(store, io);
		w.server.hasLastResort = false;
		const result = await upkeepKeyPackages(store, io);
		expect(result.lastResort).toBe(true);
	});

	it('loses no private half when two tabs refill at once, even without Web Locks', async () => {
		const { w, io } = await active();
		const a = await openStore(w.user);
		const b = await openStore(w.user);
		await Promise.all([upkeepKeyPackages(a, io), upkeepKeyPackages(b, io)]);
		const held = new Set(await made(a));
		const uploaded = w.server.uploads.flatMap((u) => [
			...u.key_packages,
			...(u.last_resort ? [u.last_resort] : [])
		]);
		expect(uploaded.length).toBeGreaterThanOrEqual(101);
		for (const id of uploaded)
			expect(held.has(id), 'an uploaded package whose key was lost').toBe(true);
		expect(w.server.oneTime).toBeLessThanOrEqual(200);
	});

	it('stops quietly at the server cap another refill already filled', async () => {
		const { w, io, store } = await active();
		// The count read says 0; by the upload another tab has filled the stock.
		w.server.beforeAnswer = async (method) => {
			if (method === 'POST') w.server.oneTime = 150;
		};
		await expect(upkeepKeyPackages(store, io)).resolves.toMatchObject({ capped: true });
	});

	it('keeps the saved state when the upload fails, and the next run goes through', async () => {
		const { w, io, store } = await active();
		const real = globalThis.fetch;
		let fail = true;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			if (fail && init?.method === 'POST' && input.endsWith('/key-packages'))
				return new Response(null, { status: 503 });
			return real(input, init);
		});
		await expect(upkeepKeyPackages(store, io)).rejects.toMatchObject({ kind: 'unreachable' });
		expect(w.server.oneTime).toBe(0);
		fail = false;
		await expect(upkeepKeyPackages(store, io)).resolves.toMatchObject({ uploaded: 100 });
		expect(w.server.oneTime).toBe(100);
	});

	it('does nothing for a device with no saved key pair', async () => {
		const w = await world();
		const store = await openStore(w.user);
		await expect(
			upkeepKeyPackages(store, { userId: w.user, deviceId: '1', module: w.module })
		).rejects.toMatchObject({ kind: 'no_device' });
	});
});
