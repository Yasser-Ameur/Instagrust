// A rotation (DESIGN 4.10.2) signs rotation_message(user, seq + 1, new key) with the seed this
// browser holds, sends it with the step up, and only after the server's 204 replaces the stored
// seed with the new one and shows the new recovery kit. Checked against a faked fetch, with the
// signature verified by Node's own Ed25519 over the bytes the server verifies.
import { pendingChange } from './pending-change.ts';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB, bytesOf, containsBytes } from './fake-indexeddb.ts';
import { fakeModule, keyPair, publicOf, verifyRotation } from './fake-mls.ts';
import { FakeServer, refusal } from './fake-server.ts';
import { identitySeed, saveIdentitySeed } from './store.ts';
import { rotateIdentity } from './rotate.ts';
import type { ChangeKit } from './change.ts';

const USER = '7310000000000001';
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');
const unb64 = (text: string) => new Uint8Array(Buffer.from(text, 'base64'));

let idb: FakeIndexedDB;
let server: FakeServer;
let old: { seed: Uint8Array; public: Uint8Array };

function device(id: string, state: 'pending' | 'active' | 'revoked') {
	return { id, name: `device ${id}`, signature_key: b64(keyPair().public), state };
}

beforeEach(async () => {
	idb = new FakeIndexedDB();
	vi.stubGlobal('indexedDB', idb);
	old = keyPair();
	await saveIdentitySeed(USER, old.seed);
	server = new FakeServer(b64(old.public), 3);
	server.devices = { status: 200, body: [device('101', 'active'), device('102', 'active')] };
	server.install();
});

afterEach(() => vi.unstubAllGlobals());

describe('rotateIdentity', () => {
	it('signs the rotation to seq + 1 with the old seed and sends the step up', async () => {
		const kits: ChangeKit[] = [];
		await rotateIdentity('101', {
			userId: USER,
			password: 'the password',
			module: async () => fakeModule(),
			showKit: async (kit) => (kits.push(kit), true)
		});
		const [post] = server.posts('/me/identity/rotate');
		const body = post.body as {
			new_identity: { identity_key: string; escrow: string; escrow_salt: string };
			new_seq: number;
			rotation_signature: string;
			password: string | null;
		};
		expect(body.new_seq).toBe(4);
		expect(body.password).toBe('the password');
		const newKey = unb64(body.new_identity.identity_key);
		const signature = unb64(body.rotation_signature);
		expect(verifyRotation(old.public, USER, 4, newKey, signature)).toBe(true);
		// Not under the new key: the new seed did not sign its own rotation.
		expect(verifyRotation(newKey, USER, 4, newKey, signature)).toBe(false);
		expect(unb64(body.new_identity.escrow)).toHaveLength(48);
		expect(unb64(body.new_identity.escrow_salt)).toHaveLength(16);
	});

	it('replaces the stored seed with the new one after the 204, then shows a kit without codes', async () => {
		const kits: ChangeKit[] = [];
		await rotateIdentity('101', {
			userId: USER,
			password: null,
			module: async () => fakeModule(),
			showKit: async (kit) => (kits.push(kit), true)
		});
		const body = server.posts('/me/identity/rotate')[0].body as {
			new_identity: { identity_key: string };
		};
		const stored = await identitySeed(USER);
		expect(stored).not.toBeNull();
		expect(b64(publicOf(stored!))).toBe(body.new_identity.identity_key);
		expect(kits).toHaveLength(1);
		expect(kits[0].kind).toBe('rotate');
		expect(kits[0].recoveryKey).toMatch(/^[01][0-9A-HJKMNP-TV-Z]{51}$/);
		expect(kits[0].storeFailure).toBeNull();
		// The record kept while the answer was unknown is gone once the kit is confirmed.
		await expect(pendingChange(USER)).resolves.toBeNull();
	});

	it('keeps the old seed when another device rotated first, and drops the record', async () => {
		server.rotate = () => {
			// Another device's rotation landed while this one was out.
			server.key = b64(keyPair().public);
			server.seq = 4;
			return refusal(409, 'conflict', { identity_seq: 4 });
		};
		await expect(
			rotateIdentity('101', {
				userId: USER,
				password: null,
				module: async () => fakeModule(),
				showKit: async () => true
			})
		).rejects.toMatchObject({ kind: 'changed' });
		expect(await identitySeed(USER)).toEqual(old.seed);
		await expect(pendingChange(USER)).resolves.toBeNull();
	});

	it('refuses before sending when the stored seed is not the identity the server holds', async () => {
		server.key = b64(keyPair().public);
		await expect(
			rotateIdentity('101', {
				userId: USER,
				password: null,
				module: async () => fakeModule(),
				showKit: async () => true
			})
		).rejects.toMatchObject({ kind: 'stale' });
		expect(server.posts('/me/identity/rotate')).toHaveLength(0);
	});

	it('puts no secret in a URL, in web storage, or in the console', async () => {
		const writes: string[] = [];
		const storage = { setItem: (k: string, v: string) => void writes.push(k, v) };
		vi.stubGlobal('localStorage', storage);
		vi.stubGlobal('sessionStorage', storage);
		const logged: unknown[] = [];
		for (const level of ['log', 'info', 'warn', 'error', 'debug'] as const)
			vi.spyOn(console, level).mockImplementation((...args) => void logged.push(...args));
		let recoveryKey = '';
		await rotateIdentity('101', {
			userId: USER,
			password: null,
			module: async () => fakeModule(),
			showKit: async (kit) => ((recoveryKey = kit.recoveryKey), true)
		});
		const newSeed = (await identitySeed(USER))!;
		expect(writes).toEqual([]);
		expect(logged).toEqual([]);
		for (const r of server.requests) {
			expect(r.url).not.toContain(recoveryKey);
			expect(r.url).not.toContain(b64(newSeed));
			expect(r.url).not.toContain(b64(old.seed));
			expect(JSON.stringify(r.body ?? null)).not.toContain(b64(newSeed));
			expect(JSON.stringify(r.body ?? null)).not.toContain(b64(old.seed));
			expect(JSON.stringify(r.body ?? null)).not.toContain(recoveryKey);
		}
		// Nothing in the browser store holds a seed or the recovery key in the clear.
		for (const value of idb.allValues()) {
			for (const bytes of bytesOf(value)) {
				expect(containsBytes(bytes, newSeed)).toBe(false);
				expect(containsBytes(bytes, old.seed)).toBe(false);
				expect(containsBytes(bytes, new TextEncoder().encode(recoveryKey))).toBe(false);
			}
		}
		vi.restoreAllMocks();
	});
});
