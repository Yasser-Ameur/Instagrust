// The chat store seals every record under an AES-GCM key that WebCrypto made non-extractable and
// IndexedDB keeps (DESIGN 4.10.2, THREAT-MODEL 7.2). A change that makes the key extractable, for
// any reason, must turn this red.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB, bytesOf, containsBytes } from '#lib/identity/fake-indexeddb.ts';
import { openStore } from './store.ts';

let idb: FakeIndexedDB;

beforeEach(() => {
	idb = new FakeIndexedDB();
	vi.stubGlobal('indexedDB', idb);
});

afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

function storedKeys(): CryptoKey[] {
	return [...idb.records().values()].flatMap((v) =>
		Object.values(v as object).filter((x): x is CryptoKey => x instanceof CryptoKey)
	);
}

describe('the chat store key', () => {
	it('is asked of WebCrypto as non-extractable, every time', async () => {
		const spy = vi.spyOn(crypto.subtle, 'generateKey');
		const store = await openStore('1');
		await store.put('x', new Uint8Array([1, 2, 3]));
		const aes = spy.mock.calls.filter(([algorithm]) => (algorithm as Algorithm).name === 'AES-GCM');
		expect(aes.length).toBeGreaterThan(0);
		for (const call of aes) expect(call[1], 'the extractable argument').toBe(false);
	});

	it('is stored as a non-extractable AES-GCM key that can only encrypt and decrypt', async () => {
		const store = await openStore('1');
		await store.put('x', new Uint8Array([1, 2, 3]));
		const keys = storedKeys();
		expect(keys.length).toBe(1);
		const [key] = keys;
		expect(key.extractable).toBe(false);
		expect(key.algorithm).toMatchObject({ name: 'AES-GCM', length: 256 });
		expect([...key.usages].sort()).toEqual(['decrypt', 'encrypt']);
		await expect(crypto.subtle.exportKey('raw', key)).rejects.toThrow();
	});

	it('keeps no record in the clear', async () => {
		const store = await openStore('1');
		const secret = crypto.getRandomValues(new Uint8Array(40));
		await store.put('secret', secret);
		expect(
			idb
				.allValues()
				.flatMap(bytesOf)
				.some((b) => containsBytes(b, secret))
		).toBe(false);
		await expect(store.get('secret')).resolves.toEqual(secret);
	});

	it('makes one key for a user however many tabs open the store at once', async () => {
		const [a, b] = await Promise.all([openStore('1'), openStore('1')]);
		await a.put('x', new Uint8Array([7]));
		await expect(b.get('x')).resolves.toEqual(new Uint8Array([7]));
		expect(storedKeys().length).toBe(1);
	});

	it('opens a record only under its own user and name', async () => {
		const a = await openStore('1');
		const b = await openStore('2');
		await a.put('x', new Uint8Array([1]));
		await b.put('x', new Uint8Array([2]));
		await expect(a.get('x')).resolves.toEqual(new Uint8Array([1]));
		await expect(b.get('x')).resolves.toEqual(new Uint8Array([2]));
		// A record moved to another name does not decrypt there.
		const raw = idb.records();
		const from = [...raw.keys()].find((k) => String(k).endsWith(':x') && String(k).includes('1:'))!;
		const to = String(from).replace(/x$/, 'y');
		idb.setRecord(from, raw.get(from));
		const moved = raw.get(from);
		(idb.databases.get('sn-chat')!.db.stores.get('records') as Map<unknown, unknown>).set(
			to,
			moved
		);
		await expect(a.get('y')).rejects.toMatchObject({ kind: 'unreadable' });
	});
});
