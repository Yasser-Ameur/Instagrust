// The upkeep a signed in device runs at start and daily: rotation when due, certificate renewal,
// key packages; and the refill the server's stock report triggers without a count read.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { keyPair } from '#lib/identity/fake-mls.ts';
import { world } from './chat-fakes.ts';
import { toBase64 } from './mls.ts';
import { certifyDevice, registerDevice } from './device.ts';
import { ChatStoreError, openStore } from './store.ts';
import { KEY_PACKAGE_META } from './keypackages.ts';
import { startChatUpkeep } from './upkeep.ts';

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

async function ready() {
	const w = await world();
	const store = await openStore(w.user);
	const base = { userId: w.user, module: w.module, name: 'Mine' };
	const record = await registerDevice(store, base);
	await certifyDevice(store, base);
	const io = { ...base, stepUp: async () => ({ password: 'pw' }), showKit: async () => true };
	return { w, io, record };
}

async function settled(check: () => boolean): Promise<void> {
	for (let i = 0; i < 6000 && !check(); i++) await new Promise((r) => setTimeout(r, 10));
	expect(check()).toBe(true);
}

describe('chat upkeep', () => {
	it('stocks the key packages at start', async () => {
		const { w, io } = await ready();
		const upkeep = startChatUpkeep(io);
		await settled(() => w.server.oneTime === 100);
		await upkeep.stop();
		expect(w.server.hasLastResort).toBe(true);
	});

	it('refills on a stock report without reading the count', async () => {
		const { w, io, record } = await ready();
		const upkeep = startChatUpkeep(io);
		await settled(() => w.server.oneTime === 100);
		const counts = w.server.count('GET', `/devices/${record.deviceId}/key-packages/count`);
		w.server.oneTime = 3;
		await upkeep.reportStock(3);
		await upkeep.stop();
		expect(w.server.oneTime).toBe(100);
		expect(w.server.count('GET', `/devices/${record.deviceId}/key-packages/count`)).toBe(counts);
	});

	it('runs the rotation step when the directory shows one due', async () => {
		const { w, io } = await ready();
		const gone = w.server.seedDevice(10 * 86_400_000);
		w.server.devices.find((d) => d.id === gone.id)!.state = 'revoked';
		w.server.rotationDue = true;
		const upkeep = startChatUpkeep(io);
		await settled(() => w.server.seq === 2);
		await upkeep.stop();
		expect(w.server.rotationDue).toBe(false);
	});

	it('runs the renewal step when the own certificate is about to run out', async () => {
		const { w, io } = await ready();
		const mine = w.server.devices[0];
		mine.expires_at_ms = Date.now() + 3 * 86_400_000;
		mine.issued_at_ms = mine.expires_at_ms - 14 * 86_400_000;
		const upkeep = startChatUpkeep(io);
		await settled(() => mine.expires_at_ms! - Date.now() > 13 * 86_400_000);
		await upkeep.stop();
	});

	it('certifies and uploads nothing under an own key the server made up, and says so', async () => {
		const { w, io } = await ready();
		w.server.oneTime = 0;
		w.server.devices[0].expires_at_ms = Date.now() + 3 * 86_400_000;
		w.server.directoryOverride = { identity_key: toBase64(keyPair().public), identity_seq: 2 };
		const warnings: boolean[] = [];
		const before = w.server.requests.length;
		const upkeep = startChatUpkeep({ ...io, onKeyWarning: (w) => warnings.push(w) });
		await settled(() => warnings.length > 0);
		await upkeep.stop();
		expect(warnings).toEqual([true]);
		const after = w.server.requests.slice(before).map((r) => `${r.method} ${r.url}`);
		expect(after.filter((r) => !r.startsWith('GET'))).toEqual([]);
		expect(w.server.uploads).toHaveLength(0);
	});

	it('clears the warning when the directory serves the pinned key again', async () => {
		const { w, io } = await ready();
		w.server.directoryOverride = { identity_key: toBase64(keyPair().public) };
		const warnings: boolean[] = [];
		const upkeep = startChatUpkeep({ ...io, onKeyWarning: (w) => warnings.push(w) });
		await settled(() => warnings.length > 0);
		await upkeep.stop();
		w.server.directoryOverride = null;
		const again = startChatUpkeep({ ...io, onKeyWarning: (w) => warnings.push(w) });
		await settled(() => warnings.length > 1);
		await again.stop();
		expect(warnings).toEqual([true, false]);
	});

	it('does nothing for a browser with no device', async () => {
		const w = await world();
		const upkeep = startChatUpkeep({
			userId: w.user,
			module: w.module,
			stepUp: async () => null,
			showKit: async () => true
		});
		await new Promise((r) => setTimeout(r, 100));
		await upkeep.stop();
		expect(w.server.requests).toHaveLength(0);
	});

	// Stalls the upload of key packages, which is the last thing a round does before it writes the
	// time of the last-resort package.
	function stallUpload(w: Awaited<ReturnType<typeof world>>) {
		let release: () => void = () => {};
		let reached: () => void = () => {};
		const held = new Promise<void>((r) => (release = r));
		const arrived = new Promise<void>((r) => (reached = r));
		w.server.beforeAnswer = async (method, path) => {
			if (method === 'POST' && path.endsWith('/key-packages')) {
				reached();
				await held;
			}
		};
		return { release, arrived };
	}

	it('stop resolves only after the running round has ended, and no write lands after it', async () => {
		const { w, io } = await ready();
		const stall = stallUpload(w);
		const upkeep = startChatUpkeep(io);
		await stall.arrived;
		let resolved = false;
		const stopped = Promise.resolve(upkeep.stop()).then(() => (resolved = true));
		await new Promise((r) => setTimeout(r, 50));
		expect(resolved).toBe(false);
		stall.release();
		await stopped;
		expect(resolved).toBe(true);
		const fresh = await openStore(w.user);
		expect(await fresh.get(KEY_PACKAGE_META)).toBeNull();
	});

	it('leaves a second sign in on a clean database after a stop mid round', async () => {
		const { w, io } = await ready();
		const stall = stallUpload(w);
		const upkeep = startChatUpkeep(io);
		await stall.arrived;
		const stopped = Promise.resolve(upkeep.stop());
		const next = await world(2, w.user);
		stall.release();
		await stopped;
		const store = await openStore(next.user);
		expect(await store.get(KEY_PACKAGE_META)).toBeNull();
		await store.put(KEY_PACKAGE_META, new Uint8Array([1]));
		expect(await store.get(KEY_PACKAGE_META)).toEqual(new Uint8Array([1]));
	});

	it('refuses a write from a store that was closed', async () => {
		const w = await world();
		const store = await openStore(w.user);
		store.close();
		await expect(store.put('x', new Uint8Array([1]))).rejects.toBeInstanceOf(ChatStoreError);
		await expect(store.putIf('x', new Uint8Array([1]), null)).rejects.toBeInstanceOf(
			ChatStoreError
		);
		await expect(store.remove('x')).rejects.toBeInstanceOf(ChatStoreError);
		expect(await (await openStore(w.user)).get('x')).toBeNull();
	});
});
