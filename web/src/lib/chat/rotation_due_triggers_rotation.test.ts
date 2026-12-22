// When the directory shows rotation_due, an active device of the user rotates the identity at
// start (DESIGN 4.10.2): it supplies the step up and hosts the recovery kit, and rotateIdentity
// does the rest. Nothing is asked of the user when no rotation is due.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { identitySeed } from '#lib/identity/store.ts';
import type { ChangeKit } from '#lib/identity/change.ts';
import { publicOf } from '#lib/identity/fake-mls.ts';
import { world } from './chat-fakes.ts';
import { certifyDevice, registerDevice, rotateWhenDue } from './device.ts';
import { openStore } from './store.ts';

afterEach(() => vi.unstubAllGlobals());

async function ready() {
	const w = await world();
	const store = await openStore(w.user);
	const base = { userId: w.user, module: w.module, name: 'Mine' };
	const record = await registerDevice(store, base);
	await certifyDevice(store, base);
	const kits: ChangeKit[] = [];
	const stepUp = vi.fn(async () => ({ password: 'pw' }));
	const io = {
		...base,
		stepUp,
		showKit: async (kit: ChangeKit) => {
			kits.push(kit);
			return true;
		}
	};
	return { w, store, io, kits, stepUp, record };
}

describe('rotation at start', () => {
	it('asks nothing and sends nothing when no rotation is due', async () => {
		const { w, store, io, stepUp } = await ready();
		await expect(rotateWhenDue(store, io)).resolves.toBe('none');
		expect(stepUp).not.toHaveBeenCalled();
		expect(w.server.base.posts('/me/identity/rotate')).toHaveLength(0);
	});

	it('rotates when the directory shows rotation_due: step up asked, kit shown, new seed kept', async () => {
		const { w, store, io, kits, stepUp } = await ready();
		const gone = w.server.seedDevice(10 * 86_400_000);
		w.server.devices.find((d) => d.id === gone.id)!.state = 'revoked';
		w.server.rotationDue = true;
		const oldKey = w.server.key;
		await expect(rotateWhenDue(store, io)).resolves.toBe('rotated');
		expect(stepUp).toHaveBeenCalledTimes(1);
		const [post] = w.server.base.posts('/me/identity/rotate');
		expect((post.body as { password: string }).password).toBe('pw');
		expect(w.server.seq).toBe(2);
		expect(w.server.key).not.toBe(oldKey);
		expect(w.server.rotationDue).toBe(false);
		expect(kits).toHaveLength(1);
		expect(kits[0].kind).toBe('rotate');
		const seed = await identitySeed(w.user);
		expect(Buffer.from(publicOf(seed!)).toString('base64')).toBe(w.server.key);
	});

	it('sends nothing when the user does not give the step up', async () => {
		const { w, store, io } = await ready();
		w.server.rotationDue = true;
		await expect(rotateWhenDue(store, { ...io, stepUp: async () => null })).resolves.toBe(
			'declined'
		);
		expect(w.server.base.posts('/me/identity/rotate')).toHaveLength(0);
		expect(w.server.seq).toBe(1);
	});

	it('does not try from a device that is not active', async () => {
		const { w, store, io, stepUp } = await ready();
		w.server.rotationDue = true;
		w.server.devices[0].state = 'revoked';
		// The directory lists no active device of the user now, which answers 404.
		await expect(rotateWhenDue(store, io)).resolves.toBe('not_active');
		expect(stepUp).not.toHaveBeenCalled();
	});

	it('does not try from a device that never certified', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const base = { userId: w.user, module: w.module, name: 'Mine' };
		await registerDevice(store, base);
		w.server.seedDevice(5 * 86_400_000);
		w.server.rotationDue = true;
		const stepUp = vi.fn(async () => ({ password: 'pw' }));
		await expect(
			rotateWhenDue(store, { ...base, stepUp, showKit: async () => true })
		).resolves.toBe('not_active');
		expect(stepUp).not.toHaveBeenCalled();
	});

	it('two tabs that both see it due leave one rotation, and the second says it is done', async () => {
		const { w, store, io } = await ready();
		w.server.rotationDue = true;
		const other = await openStore(w.user);
		const results = await Promise.all([rotateWhenDue(store, io), rotateWhenDue(other, io)]);
		expect(w.server.seq).toBe(2);
		expect(results.filter((r) => r === 'rotated')).toHaveLength(1);
		expect(results.filter((r) => r === 'none' || r === 'elsewhere').length).toBe(1);
	});
});
