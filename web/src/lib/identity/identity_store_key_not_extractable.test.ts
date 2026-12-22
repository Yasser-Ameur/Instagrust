import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB, bytesOf, containsBytes } from './fake-indexeddb.ts';
import { IdentityStoreError, identitySeed, saveIdentitySeed, storeErrorSentence } from './store.ts';

// Node has WebCrypto (globalThis.crypto) but no IndexedDB: the store runs against the in-memory
// FakeIndexedDB, which copies values with structuredClone as the real one does.
let idb: FakeIndexedDB;

beforeEach(() => {
	idb = new FakeIndexedDB();
	vi.stubGlobal('indexedDB', idb);
});

afterEach(() => {
	vi.unstubAllGlobals();
});

function seedBytes(): Uint8Array {
	return crypto.getRandomValues(new Uint8Array(32));
}

// Every save in these tests must succeed: a refusal is an assertion failure, not a stray throw.
async function save(userId: string, seed: Uint8Array): Promise<void> {
	await expect(saveIdentitySeed(userId, seed)).resolves.toBeUndefined();
}

type Rec = { key: CryptoKey; iv: Uint8Array; data: ArrayBuffer };

async function kindOf(promise: Promise<unknown>): Promise<string> {
	const e = await promise.then(
		() => null,
		(err: unknown) => err
	);
	expect(e).toBeInstanceOf(IdentityStoreError);
	return (e as IdentityStoreError).kind;
}

describe('identity store', () => {
	it('answers null for a user with no saved seed', async () => {
		await expect(identitySeed('7310000000000001')).resolves.toBeNull();
	});

	it('returns the seed saved for that user', async () => {
		const seed = seedBytes();
		await expect(saveIdentitySeed('7310000000000001', seed)).resolves.toBeUndefined();
		await expect(identitySeed('7310000000000001')).resolves.toEqual(seed);
	});

	it('keeps both seeds when two users sign up in one browser', async () => {
		const a = seedBytes();
		const b = seedBytes();
		await save('1', a);
		await save('2', b);
		await expect(identitySeed('1')).resolves.toEqual(a);
		await expect(identitySeed('2')).resolves.toEqual(b);
		await expect(identitySeed('3')).resolves.toBeNull();
	});

	it('wraps each seed with a non-extractable AES-GCM key kept in IndexedDB', async () => {
		await save('1', seedBytes());
		const keys = idb
			.allValues()
			.flatMap((v) => Object.values(v as object))
			.filter((v): v is CryptoKey => v instanceof CryptoKey);
		expect(keys).toHaveLength(1);
		const [key] = keys;
		expect(key.extractable).toBe(false);
		expect(key.algorithm.name).toBe('AES-GCM');
		expect((key.algorithm as AesKeyAlgorithm).length).toBe(256);
		expect([...key.usages].sort()).toEqual(['decrypt', 'encrypt']);
		await expect(crypto.subtle.exportKey('raw', key)).rejects.toThrow();
		await expect(crypto.subtle.exportKey('jwk', key)).rejects.toThrow();
	});

	it('never stores the raw seed bytes', async () => {
		const seed = seedBytes();
		await save('1', seed);
		const stored = idb.allValues().flatMap(bytesOf);
		expect(stored.length).toBeGreaterThan(0);
		for (const bytes of stored) expect(containsBytes(bytes, seed)).toBe(false);
	});

	it('does not decrypt one user record under another user id', async () => {
		await save('1', seedBytes());
		await save('2', seedBytes());
		const records = idb.records();
		idb.setRecord('2', structuredClone(records.get('1')));
		expect(await kindOf(identitySeed('2'))).toBe('unreadable');
	});

	it('refuses a tampered ciphertext or IV', async () => {
		await save('1', seedBytes());
		const rec = idb.records().get('1') as Rec;
		const data = new Uint8Array(rec.data.slice(0));
		data[0] ^= 1;
		idb.setRecord('1', { ...rec, data: data.buffer });
		expect(await kindOf(identitySeed('1'))).toBe('unreadable');

		await save('9', seedBytes());
		const rec9 = idb.records().get('9') as Rec;
		const iv = new Uint8Array(rec9.iv);
		iv[0] ^= 1;
		idb.setRecord('9', { ...rec9, iv });
		expect(await kindOf(identitySeed('9'))).toBe('unreadable');
	});

	it('saves the same seed again for one user without change', async () => {
		const seed = seedBytes();
		await save('1', seed);
		await expect(saveIdentitySeed('1', new Uint8Array(seed))).resolves.toBeUndefined();
		await expect(identitySeed('1')).resolves.toEqual(seed);
	});

	it('refuses a second, different seed for one user and keeps the first', async () => {
		const first = seedBytes();
		await save('1', first);
		expect(await kindOf(saveIdentitySeed('1', seedBytes()))).toBe('conflict');
		await expect(identitySeed('1')).resolves.toEqual(first);
	});

	it('reports a browser without IndexedDB', async () => {
		vi.stubGlobal('indexedDB', undefined);
		expect(await kindOf(saveIdentitySeed('1', seedBytes()))).toBe('unavailable');
		expect(await kindOf(identitySeed('1'))).toBe('unavailable');
	});

	it('reports a full disk', async () => {
		idb.failWrites = new DOMException('quota', 'QuotaExceededError');
		expect(await kindOf(saveIdentitySeed('1', seedBytes()))).toBe('quota');
		idb.failWrites = null;
		await expect(identitySeed('1')).resolves.toBeNull();
	});

	it('has a sentence for the user for every kind of failure, naming no value', () => {
		for (const kind of ['unavailable', 'quota', 'unreadable', 'conflict'] as const) {
			const text = storeErrorSentence(kind);
			expect(text, kind).toMatch(/^[A-Z].*\.$/);
			expect(new IdentityStoreError(kind).message).not.toMatch(/[0-9a-f]{16}/);
		}
		expect(storeErrorSentence('quota')).toContain('space');
	});

	it('refuses a seed that is not 32 bytes, naming no byte of it', async () => {
		const short = new Uint8Array([7, 7, 7]);
		await expect(saveIdentitySeed('1', short)).rejects.toThrow(/32 bytes/);
	});
});
