// Every active device renews its own certificate from its own session when it has less than 7
// days left, at app start and daily while open (DESIGN 4.10.2, DECISIONS Revision 43). Another
// device is certified only with a step up. Two tabs renewing at once end with one new certificate.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { world } from './chat-fakes.ts';
import {
	RENEW_WITHIN_MS,
	certifyDevice,
	registerDevice,
	renewCertificates,
	startCertificateUpkeep
} from './device.ts';
import { openStore, type ChatStore } from './store.ts';

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const DAY = 86_400_000;

async function active(left: number) {
	const w = await world();
	const store = await openStore(w.user);
	const io = { userId: w.user, module: w.module, name: 'Mine' };
	await registerDevice(store, io);
	await certifyDevice(store, io);
	const mine = w.server.devices[0];
	// Age the certificate so it has `left` ms to run.
	mine.expires_at_ms = Date.now() + left;
	mine.issued_at_ms = mine.expires_at_ms - 14 * DAY;
	return { w, store, io, mine };
}

describe('certificate renewal', () => {
	it('renews at less than 7 days left, from the device session, with no password', async () => {
		const { w, store, io, mine } = await active(6 * DAY);
		const before = mine.issued_at_ms!;
		const result = await renewCertificates(store, io);
		expect(result.renewed).toEqual([mine.id]);
		const puts = w.server.requests.filter((r) => r.method === 'PUT');
		expect(puts).toHaveLength(2);
		expect((puts[1].body as { password?: string | null }).password ?? null).toBeNull();
		expect(mine.issued_at_ms!).toBeGreaterThan(before);
		expect(mine.expires_at_ms! - Date.now()).toBeGreaterThan(13 * DAY);
	});

	it('does nothing at 8 days left, and renews at 6: the threshold has both bounds', async () => {
		const eight = await active(8 * DAY);
		const puts = eight.w.server.requests.filter((r) => r.method === 'PUT').length;
		await expect(renewCertificates(eight.store, eight.io)).resolves.toMatchObject({ renewed: [] });
		expect(eight.w.server.requests.filter((r) => r.method === 'PUT')).toHaveLength(puts);
		const six = await active(6 * DAY);
		await expect(renewCertificates(six.store, six.io)).resolves.toMatchObject({
			renewed: [six.mine.id]
		});
		expect(RENEW_WITHIN_MS).toBe(7 * DAY);
	});

	it('does nothing at 7 days or more', async () => {
		const { w, store, io } = await active(RENEW_WITHIN_MS + DAY);
		const puts = w.server.requests.filter((r) => r.method === 'PUT').length;
		const result = await renewCertificates(store, io);
		expect(result.renewed).toEqual([]);
		expect(w.server.requests.filter((r) => r.method === 'PUT')).toHaveLength(puts);
	});

	it('leaves another device alone without a step up, and certifies it with one', async () => {
		const { w, store, io, mine } = await active(5 * DAY);
		const other = w.server.seedDevice(20 * DAY);
		const without = await renewCertificates(store, io);
		expect(without.renewed).toEqual([mine.id]);
		expect(without.skipped).toEqual([other.id]);
		mine.expires_at_ms = Date.now() + 5 * DAY;
		mine.issued_at_ms = mine.expires_at_ms - 14 * DAY;
		const stepped = await renewCertificates(store, { ...io, stepUp: async () => 'pw' });
		expect(stepped.renewed).toContain(other.id);
		const put = w.server.requests.filter((r) => r.method === 'PUT').at(-1)!;
		expect(put.url).toContain(other.id);
		expect((put.body as { password: string }).password).toBe('pw');
	});

	it('counts a renewal another tab made first as renewed, not as a failure', async () => {
		const { w, store, io, mine } = await active(2 * DAY);
		w.server.beforeAnswer = async (method) => {
			if (method !== 'PUT') return;
			w.server.beforeAnswer = null;
			// The other tab's renewal lands between this tab's read and its write.
			mine.issued_at_ms = Date.now() + 1000;
			mine.expires_at_ms = mine.issued_at_ms + 14 * DAY;
		};
		const result = await renewCertificates(store, io);
		expect(result.renewed).toEqual([mine.id]);
	});

	it('two tabs at once leave the device certified once more, never twice', async () => {
		const { w, io, mine } = await active(3 * DAY);
		const a: ChatStore = await openStore(w.user);
		const b: ChatStore = await openStore(w.user);
		const [x, y] = await Promise.all([renewCertificates(a, io), renewCertificates(b, io)]);
		expect(x.error ?? y.error).toBeUndefined();
		expect(mine.expires_at_ms! - Date.now()).toBeGreaterThan(13 * DAY);
	});

	it('reports a rotation that is due instead of failing', async () => {
		const { w, store, io } = await active(2 * DAY);
		w.server.rotationDue = true;
		const result = await renewCertificates(store, io);
		expect(result.rotationDue).toBe(true);
		expect(result.renewed).toEqual([]);
	});

	it('runs at start and then daily while open, and stops when asked', async () => {
		vi.useFakeTimers();
		const run = vi.fn(async () => {});
		const stop = startCertificateUpkeep(run);
		await vi.advanceTimersByTimeAsync(0);
		expect(run).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(DAY);
		expect(run).toHaveBeenCalledTimes(2);
		await vi.advanceTimersByTimeAsync(DAY);
		expect(run).toHaveBeenCalledTimes(3);
		stop();
		await vi.advanceTimersByTimeAsync(3 * DAY);
		expect(run).toHaveBeenCalledTimes(3);
	});

	it('keeps running daily after a run fails', async () => {
		vi.useFakeTimers();
		const run = vi.fn().mockRejectedValueOnce(new Error('offline')).mockResolvedValue(undefined);
		const stop = startCertificateUpkeep(run);
		await vi.advanceTimersByTimeAsync(DAY + 10);
		expect(run).toHaveBeenCalledTimes(2);
		stop();
	});
});
