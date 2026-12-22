// The own identity pin is only ever set from a key proven against the seed this browser holds, or
// reached from the pinned key by a signed chain. A directory a server makes up never moves it,
// whether a pin is held or not, and the page is told (the state 'foreign_key').
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { keyPair, signRotation } from '#lib/identity/fake-mls.ts';
import { world } from './chat-fakes.ts';
import { DEVICE, certifyDevice, refreshOwnPin, registerDevice, rotateWhenDue } from './device.ts';
import { PINS, readPins } from './pins.ts';
import { openStore, type ChatStore } from './store.ts';
import { toBase64 } from './mls.ts';

afterEach(() => vi.unstubAllGlobals());

async function ready() {
	const w = await world();
	const store = await openStore(w.user);
	const base = { userId: w.user, module: w.module, name: 'Mine' };
	await registerDevice(store, base);
	await certifyDevice(store, base);
	const io = { ...base, stepUp: async () => null, showKit: async () => true };
	return { w, store, io, original: w.server.key };
}

// The hostile answers: a made up key with no chain, a chain from nowhere, a chain
// signed by a key that is not the pinned one, and a reset claim.
function hostile(w: Awaited<ReturnType<typeof ready>>['w']) {
	const fake = keyPair();
	const madeUp = keyPair();
	const fakeKey = toBase64(fake.public);
	const orig = w.server.key;
	const sig = (seed: Uint8Array, seq: number) =>
		toBase64(signRotation(seed, w.user, seq, fake.public));
	return {
		fakeKey,
		cases: {
			'wrong key, same seq': { identity_key: fakeKey },
			'wrong key, next seq, no signature': { identity_key: fakeKey, identity_seq: 2 },
			'prev is the pinned key, random signature': {
				identity_key: fakeKey,
				identity_seq: 2,
				prev_identity_key: orig,
				rotation_signature: toBase64(new Uint8Array(64).fill(7))
			},
			'prev is a made up key that signed it': {
				identity_key: fakeKey,
				identity_seq: 2,
				prev_identity_key: toBase64(madeUp.public),
				rotation_signature: sig(madeUp.seed, 2)
			},
			'prev is the pinned key, signed by a made up key': {
				identity_key: fakeKey,
				identity_seq: 2,
				prev_identity_key: orig,
				rotation_signature: sig(madeUp.seed, 2)
			},
			'a reset claim with no chain': {
				identity_key: fakeKey,
				identity_seq: 2,
				identity_reset_at: '2026-12-01T00:00:00Z'
			}
		} as Record<string, Record<string, unknown>>
	};
}

const NAMES = [
	'wrong key, same seq',
	'wrong key, next seq, no signature',
	'prev is the pinned key, random signature',
	'prev is a made up key that signed it',
	'prev is the pinned key, signed by a made up key',
	'a reset claim with no chain'
];

describe('the own pin against a server that serves another key', () => {
	for (const withPin of [true, false]) {
		for (const name of NAMES) {
			it(`never pins it (${name}, ${withPin ? 'a pin held' : 'no pin'}) and says so`, async () => {
				const { w, store, io, original } = await ready();
				if (!withPin) await store.remove(PINS);
				const h = hostile(w);
				w.server.directoryOverride = h.cases[name];
				await expect(rotateWhenDue(store, io)).resolves.toBe('foreign_key');
				const pin = (await readPins(store))[w.user];
				if (withPin) expect(pin).toEqual({ identity_key: original, seq: 1 });
				else expect(pin).toBeUndefined();
			});
		}
	}

	it('moves the pin on a real rotation by another device, which a stale seed then meets', async () => {
		const { w, store, io, original } = await ready();
		const next = keyPair();
		w.server.directoryOverride = {
			identity_key: toBase64(next.public),
			identity_seq: 2,
			prev_identity_key: original,
			rotation_signature: toBase64(signRotation(w.seed, w.user, 2, next.public))
		};
		await expect(rotateWhenDue(store, io)).resolves.toBe('none');
		expect((await readPins(store))[w.user]).toEqual({
			identity_key: toBase64(next.public),
			seq: 2
		});
	});

	for (const withPin of [true, false]) {
		it(`refuses a signed chain that jumps the sequence by two (${withPin ? 'a pin held' : 'no pin'}), as sn-mls does`, async () => {
			const { w, store, io, original } = await ready();
			if (!withPin) await store.remove(PINS);
			const next = keyPair();
			w.server.directoryOverride = {
				identity_key: toBase64(next.public),
				identity_seq: 3,
				prev_identity_key: original,
				rotation_signature: toBase64(signRotation(w.seed, w.user, 3, next.public))
			};
			await expect(rotateWhenDue(store, io)).resolves.toBe('foreign_key');
			const pin = (await readPins(store))[w.user];
			if (withPin) expect(pin).toEqual({ identity_key: original, seq: 1 });
			else expect(pin).toBeUndefined();
		});
	}

	it('pins the served key when no pin is held and the seed proves it', async () => {
		const { w, store, io, original } = await ready();
		await store.remove(PINS);
		await expect(rotateWhenDue(store, io)).resolves.toBe('none');
		expect((await readPins(store))[w.user]).toEqual({ identity_key: original, seq: 1 });
	});

	it('pins nothing and warns of nothing when no pin and no seed are held', async () => {
		const { w, store, io } = await ready();
		const device = await store.get(DEVICE);
		vi.stubGlobal('indexedDB', new FakeIndexedDB());
		const fresh = await openStore(w.user);
		await fresh.put(DEVICE, device!);
		w.server.directoryOverride = { identity_key: toBase64(keyPair().public) };
		await expect(rotateWhenDue(fresh, io)).resolves.toBe('none');
		expect(await readPins(fresh)).toEqual({});
	});

	it('pins a device registered before the pin existed at its next start', async () => {
		const { w, store, io, original } = await ready();
		await store.remove(PINS);
		expect(await readPins(store)).toEqual({});
		await rotateWhenDue(store, io);
		expect((await readPins(store))[w.user]).toEqual({ identity_key: original, seq: 1 });
	});

	it('keeps a pin write that failed observable, and writes it at the next start', async () => {
		const { w, store, io, original } = await ready();
		await store.remove(PINS);
		let failures = 1;
		const flaky: ChatStore = {
			...store,
			async putIf(name, bytes, version) {
				if (name === PINS && failures-- > 0) throw new Error('the disk is full');
				return store.putIf(name, bytes, version);
			}
		};
		const directory = (await (await fetch(`/api/v1/users/${w.user}/devices`)).json()) as never;
		await expect(refreshOwnPin(flaky, directory, io)).resolves.toBe('unwritten');
		expect(await readPins(store)).toEqual({});
		await rotateWhenDue(flaky, io);
		expect((await readPins(store))[w.user]).toEqual({ identity_key: original, seq: 1 });
	});
});
