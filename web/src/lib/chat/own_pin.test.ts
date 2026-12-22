// The security code needs a pin for both users, the user's own included (ruling):
// the own identity key is pinned when the seed is written and when a device registers, and the
// pin moves on a rotation. The write is the versioned one, so two tabs never fight over it.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { keyPair } from '#lib/identity/fake-mls.ts';
import type { Directory } from '#lib/api/types.ts';
import { toBase64 } from './mls.ts';
import { ChatServer, chatFakeModule, sealEscrow, world } from './chat-fakes.ts';
import { certifyDevice, registerDevice, rotateWhenDue, unlockFromEscrow } from './device.ts';
import { pinOwn, readPins, updatePins } from './pins.ts';
import { openStore } from './store.ts';

afterEach(() => vi.unstubAllGlobals());

const USER = '7310000000000001';
const KEY_TEXT = '0' + 'ABCDEFGHJKMNPQRSTVWXYZ0123456789'.repeat(2).slice(0, 51);

function newBrowser() {
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
	const mod = chatFakeModule();
	const pair = keyPair();
	const server = new ChatServer(pair.seed, 4, USER);
	server.install();
	server.base.escrow = {
		status: 200,
		body: {
			user_id: USER,
			identity_key: server.key,
			seq: server.seq,
			escrow: toBase64(sealEscrow(pair.seed, mod.recovery_key_parse(KEY_TEXT))),
			escrow_salt: toBase64(new Uint8Array(16))
		}
	};
	return { server, io: { userId: USER, module: async () => mod } };
}

function directoryOf(user: string, key: Uint8Array, seq = 1): Directory {
	return {
		user_id: user,
		identity_key: toBase64(key),
		identity_seq: seq,
		prev_identity_key: null,
		rotation_signature: null,
		rotation_due: false,
		identity_reset_at: null,
		devices: []
	};
}

describe('the own identity pin', () => {
	it('exists after the seed is unlocked from the escrow', async () => {
		const b = newBrowser();
		await unlockFromEscrow(KEY_TEXT, b.io);
		const pins = await readPins(await openStore(USER));
		expect(pins[USER]).toEqual({ identity_key: b.server.key, seq: 4 });
	});

	it('replaces an old pin of the own key when the seed just proved the served key', async () => {
		const b = newBrowser();
		const store = await openStore(USER);
		await pinOwn(store, directoryOf(USER, keyPair().public, 2));
		await unlockFromEscrow(KEY_TEXT, { ...b.io, store });
		expect((await readPins(store))[USER]).toEqual({ identity_key: b.server.key, seq: 4 });
	});

	it('exists after a device registers and certifies itself', async () => {
		const w = await world(3);
		const store = await openStore(w.user);
		const io = { userId: w.user, module: w.module, name: 'Mine' };
		await registerDevice(store, io);
		await certifyDevice(store, io);
		expect((await readPins(store))[w.user]).toEqual({ identity_key: w.server.key, seq: 3 });
	});

	it('moves when the identity rotates', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const base = { userId: w.user, module: w.module, name: 'Mine' };
		await registerDevice(store, base);
		await certifyDevice(store, base);
		const oldKey = w.server.key;
		expect((await readPins(store))[w.user].identity_key).toBe(oldKey);
		const gone = w.server.seedDevice(10 * 86_400_000);
		w.server.devices.find((d) => d.id === gone.id)!.state = 'revoked';
		w.server.rotationDue = true;
		const io = { ...base, stepUp: async () => ({ password: 'pw' }), showKit: async () => true };
		await expect(rotateWhenDue(store, io)).resolves.toBe('rotated');
		const pin = (await readPins(store))[w.user];
		expect(w.server.key).not.toBe(oldKey);
		expect(pin).toEqual({ identity_key: w.server.key, seq: 2 });
	});

	it('is not fought over by two tabs writing it at once', async () => {
		vi.stubGlobal('indexedDB', new FakeIndexedDB());
		const a = await openStore('1');
		const b = await openStore('1');
		const key = keyPair().public;
		await Promise.all([pinOwn(a, directoryOf('1', key)), pinOwn(b, directoryOf('1', key))]);
		expect(await readPins(a)).toEqual({ '1': { identity_key: toBase64(key), seq: 1 } });
	});

	it('loses no other pin when it is written between another tab read and write', async () => {
		vi.stubGlobal('indexedDB', new FakeIndexedDB());
		const a = await openStore('1');
		const b = await openStore('1');
		const mod = async () => chatFakeModule();
		const other = keyPair().public;
		let raced = false;
		const slow = {
			...a,
			async read(name: string) {
				const held = await a.read(name);
				if (!raced) {
					raced = true;
					await updatePins(b, [directoryOf('2', other)], mod);
				}
				return held;
			}
		};
		await pinOwn(slow, directoryOf('1', keyPair().public));
		expect(Object.keys(await readPins(a)).sort()).toEqual(['1', '2']);
	});
});
