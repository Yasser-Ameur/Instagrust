// On a new browser with no device, the seed is unlocked from the server's escrow with the recovery
// key (DESIGN 4.10.2). The seed is written only after an escrow read confirms its key, and never
// from a read that is out of date or names another user (DECISIONS Revision 46).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { identitySeed, saveIdentitySeed } from '#lib/identity/store.ts';
import { keyPair } from '#lib/identity/fake-mls.ts';
import { toBase64 } from './mls.ts';
import { ChatServer, chatFakeModule, sealEscrow } from './chat-fakes.ts';
import { unlockFromEscrow } from './device.ts';

afterEach(() => vi.unstubAllGlobals());

const USER = '7310000000000001';
const KEY_TEXT = '0' + 'ABCDEFGHJKMNPQRSTVWXYZ0123456789'.repeat(2).slice(0, 51);

function browser() {
	const idb = new FakeIndexedDB();
	vi.stubGlobal('indexedDB', idb);
	const mod = chatFakeModule();
	const pair = keyPair();
	const server = new ChatServer(pair.seed, 4, USER);
	server.install();
	const escrow = (seed = pair.seed, text = KEY_TEXT) => ({
		status: 200,
		body: {
			user_id: USER,
			identity_key: server.key,
			seq: server.seq,
			escrow: toBase64(sealEscrow(seed, mod.recovery_key_parse(text))),
			escrow_salt: toBase64(new Uint8Array(16))
		}
	});
	server.base.escrow = escrow();
	return { idb, mod, pair, server, escrow, io: { userId: USER, module: async () => mod } };
}

describe('unlocking the seed from the escrow', () => {
	it('opens the escrow with the recovery key and stores the seed under the user', async () => {
		const b = browser();
		await unlockFromEscrow(KEY_TEXT, b.io);
		await expect(identitySeed(USER)).resolves.toEqual(b.pair.seed);
	});

	it('takes the key as typed: spaces, hyphens and lower case', async () => {
		const b = browser();
		const typed = KEY_TEXT.match(/.{1,4}/g)!
			.join(' - ')
			.toLowerCase();
		b.mod.recovery_key_parse = (t: string) =>
			chatFakeModule().recovery_key_parse(t.replace(/[\s-]/g, '').toUpperCase());
		await unlockFromEscrow(typed, b.io);
		await expect(identitySeed(USER)).resolves.toEqual(b.pair.seed);
	});

	it('writes nothing for a wrong recovery key', async () => {
		const b = browser();
		const wrong = '1' + KEY_TEXT.slice(1);
		await expect(unlockFromEscrow(wrong, b.io)).rejects.toMatchObject({ kind: 'wrong_key' });
		await expect(identitySeed(USER)).resolves.toBeNull();
	});

	it('writes nothing from an escrow that names another user', async () => {
		const b = browser();
		const e = b.escrow();
		(e.body as { user_id: string }).user_id = '7310000000000009';
		b.server.base.escrow = e;
		await expect(unlockFromEscrow(KEY_TEXT, b.io)).rejects.toMatchObject({ kind: 'other_user' });
		await expect(identitySeed(USER)).resolves.toBeNull();
	});

	it('writes nothing when the seed is not the key the server holds: an old escrow served again', async () => {
		const b = browser();
		const old = keyPair();
		b.server.base.escrow = b.escrow(old.seed);
		await expect(unlockFromEscrow(KEY_TEXT, b.io)).rejects.toMatchObject({ kind: 'stale' });
		await expect(identitySeed(USER)).resolves.toBeNull();
	});

	it('writes nothing from a tab that stalled while the identity changed', async () => {
		const b = browser();
		let reads = 0;
		const first = b.escrow();
		b.server.base.escrow = () => {
			reads += 1;
			if (reads === 1) return first;
			// By the second read the server holds a rotated key.
			b.server.base.key = toBase64(keyPair().public);
			b.server.base.seq = 5;
			return b.server.base.identity(b.server.key, 5);
		};
		await expect(unlockFromEscrow(KEY_TEXT, b.io)).rejects.toMatchObject({ kind: 'changed' });
		expect(reads).toBe(2);
		await expect(identitySeed(USER)).resolves.toBeNull();
	});

	it('leaves a different seed already stored alone', async () => {
		const b = browser();
		const mine = crypto.getRandomValues(new Uint8Array(32));
		await saveIdentitySeed(USER, mine);
		await expect(unlockFromEscrow(KEY_TEXT, b.io)).rejects.toMatchObject({ kind: 'conflict' });
		await expect(identitySeed(USER)).resolves.toEqual(mine);
	});

	it('is safe to run twice, as two tabs do', async () => {
		const b = browser();
		await Promise.all([unlockFromEscrow(KEY_TEXT, b.io), unlockFromEscrow(KEY_TEXT, b.io)]);
		await expect(identitySeed(USER)).resolves.toEqual(b.pair.seed);
	});

	it('says there is nothing to unlock for an account with no identity', async () => {
		const b = browser();
		b.server.base.escrow = { status: 404, body: { error: { code: 'not_found', message: 'x' } } };
		await expect(unlockFromEscrow(KEY_TEXT, b.io)).rejects.toMatchObject({ kind: 'no_identity' });
	});
});
