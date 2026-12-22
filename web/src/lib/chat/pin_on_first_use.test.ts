// Identity pinning (DESIGN 4.10.2): the first key served for a user is pinned as served, a rotation
// the pinned key signed moves the pin, and any other change is reported and leaves the pin until
// the user confirms. The pins are the output of sn-mls's update_pins, kept in the sealed store.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { keyPair } from '#lib/identity/fake-mls.ts';
import type { Directory } from '#lib/api/types.ts';
import { toBase64 } from './mls.ts';
import { chatFakeModule } from './chat-fakes.ts';
import { confirmPin, readPins, updatePins } from './pins.ts';
import { openStore } from './store.ts';
import { sign } from 'node:crypto';
import { createPrivateKey } from 'node:crypto';
import { rotationMessage } from '#lib/identity/fake-mls.ts';

beforeEach(() => {
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
});
afterEach(() => vi.unstubAllGlobals());

const mod = async () => chatFakeModule();

function directory(
	user: string,
	key: Uint8Array,
	seq = 1,
	extra: Partial<Directory> = {}
): Directory {
	return {
		user_id: user,
		identity_key: toBase64(key),
		identity_seq: seq,
		prev_identity_key: null,
		rotation_signature: null,
		rotation_due: false,
		identity_reset_at: null,
		devices: [],
		...extra
	};
}

function rotation(oldSeed: Uint8Array, user: string, seq: number, newKey: Uint8Array) {
	const der = Buffer.concat([
		Buffer.from('302e020100300506032b657004220420', 'hex'),
		Buffer.from(oldSeed)
	]);
	const priv = createPrivateKey({ key: der, format: 'der', type: 'pkcs8' });
	return toBase64(new Uint8Array(sign(null, rotationMessage(user, BigInt(seq), newKey), priv)));
}

const ANA = '7310000000000002';

describe('pinning on first use', () => {
	it('pins the key a user is first served, without listing a change', async () => {
		const store = await openStore('1');
		const k = keyPair();
		const result = await updatePins(store, [directory(ANA, k.public)], mod);
		expect(result.changed).toEqual([]);
		expect(await readPins(store)).toEqual({
			[ANA]: { identity_key: toBase64(k.public), seq: 1 }
		});
	});

	it('keeps the pin across a reopen, and the same key again changes nothing', async () => {
		const k = keyPair();
		await updatePins(await openStore('1'), [directory(ANA, k.public)], mod);
		const again = await openStore('1');
		const result = await updatePins(again, [directory(ANA, k.public)], mod);
		expect(result.changed).toEqual([]);
		expect((await readPins(again))[ANA].identity_key).toBe(toBase64(k.public));
	});

	it('moves the pin on a rotation the pinned key signed, and says it rotated', async () => {
		const store = await openStore('1');
		const old = keyPair();
		await updatePins(store, [directory(ANA, old.public)], mod);
		const next = keyPair();
		const result = await updatePins(
			store,
			[
				directory(ANA, next.public, 2, {
					prev_identity_key: toBase64(old.public),
					rotation_signature: rotation(old.seed, ANA, 2, next.public)
				})
			],
			mod
		);
		expect(result.changed).toEqual([{ user_id: ANA, kind: 'rotated' }]);
		expect((await readPins(store))[ANA]).toEqual({ identity_key: toBase64(next.public), seq: 2 });
	});

	it('keeps the pin and reports an unexplained change, and a reset as a reset', async () => {
		const store = await openStore('1');
		const old = keyPair();
		await updatePins(store, [directory(ANA, old.public)], mod);
		const other = keyPair();
		const a = await updatePins(store, [directory(ANA, other.public, 2)], mod);
		expect(a.changed).toEqual([{ user_id: ANA, kind: 'unexplained' }]);
		const b = await updatePins(
			store,
			[directory(ANA, other.public, 2, { identity_reset_at: '2026-12-18T10:00:00Z' })],
			mod
		);
		expect(b.changed).toEqual([{ user_id: ANA, kind: 'reset' }]);
		expect((await readPins(store))[ANA].identity_key).toBe(toBase64(old.public));
	});

	it('moves a kept pin only when the user confirms the new key', async () => {
		const store = await openStore('1');
		const old = keyPair();
		await updatePins(store, [directory(ANA, old.public)], mod);
		const other = keyPair();
		const served = directory(ANA, other.public, 2);
		await updatePins(store, [served], mod);
		await confirmPin(store, served);
		expect(await readPins(store)).toEqual({
			[ANA]: { identity_key: toBase64(other.public), seq: 2 }
		});
		const again = await updatePins(store, [served], mod);
		expect(again.changed).toEqual([]);
	});

	it('loses no pin when two tabs pin different users at once', async () => {
		const a = await openStore('1');
		const b = await openStore('1');
		const BOB = '7310000000000003';
		const ka = keyPair();
		const kb = keyPair();
		await Promise.all([
			updatePins(a, [directory(ANA, ka.public)], mod),
			updatePins(b, [directory(BOB, kb.public)], mod)
		]);
		const pins = await readPins(a);
		expect(Object.keys(pins).sort()).toEqual([ANA, BOB]);
	});

	it('keeps each user in this browser to pins of their own', async () => {
		const k = keyPair();
		await updatePins(await openStore('1'), [directory(ANA, k.public)], mod);
		expect(await readPins(await openStore('2'))).toEqual({});
	});

	it('confirmPin loses no pin when another tab pins a user between its read and its write', async () => {
		const a = await openStore('1');
		const b = await openStore('1');
		const BOB = '7310000000000003';
		const ka = keyPair();
		const kb = keyPair();
		let raced = false;
		const slow = {
			...a,
			async read(name: string) {
				const held = await a.read(name);
				if (!raced) {
					raced = true;
					await updatePins(b, [directory(BOB, kb.public)], mod);
				}
				return held;
			}
		};
		await confirmPin(slow, directory(ANA, ka.public, 2));
		const pins = await readPins(a);
		expect(Object.keys(pins).sort()).toEqual([ANA, BOB]);
	});

	it('confirmPin in two tabs at once keeps both confirmations', async () => {
		const a = await openStore('1');
		const b = await openStore('1');
		const BOB = '7310000000000003';
		await Promise.all([
			confirmPin(a, directory(ANA, keyPair().public, 2)),
			confirmPin(b, directory(BOB, keyPair().public, 2))
		]);
		expect(Object.keys(await readPins(a)).sort()).toEqual([ANA, BOB]);
	});
});
