// The passkey wrap of the chat store, against a fake authenticator: records are wrapped with a key
// from the credential's PRF, open again with the same credential, and stay locked without it.
// Nothing calls the wrap yet; the chat screens track owns offering it and the reset when the
// authenticator is gone (DECISIONS Revision 55).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { browserPrf, type CredentialsHost } from './prf.ts';
import { ChatStoreError, openStore } from './store.ts';

beforeEach(() => {
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
	vi.stubGlobal('PublicKeyCredential', class {});
});
afterEach(() => vi.unstubAllGlobals());

const bytes = (...n: number[]) => new Uint8Array(n);

// An authenticator with a secret of its own: the PRF output is a hash of the secret and input.
function authenticator(secret: string, options: { prf?: boolean } = {}) {
	const id = new TextEncoder().encode(`credential-${secret}`).buffer as ArrayBuffer;
	const state = { present: true };
	const output = async (input: BufferSource) => {
		const joined = new Uint8Array([
			...new TextEncoder().encode(secret),
			...new Uint8Array(input as ArrayBuffer)
		]);
		return crypto.subtle.digest('SHA-256', joined);
	};
	const host: CredentialsHost = {
		async create() {
			return {
				rawId: id,
				getClientExtensionResults: () => (options.prf === false ? {} : { prf: { enabled: true } })
			} as unknown as Credential;
		},
		get: async () => null
	};
	// The PRF output answers the input the request carries; nothing while the authenticator is away.
	host.get = async (request) => {
		if (!state.present) return null;
		const first = (request.publicKey?.extensions as { prf?: { eval?: { first: BufferSource } } })
			?.prf?.eval?.first as BufferSource;
		const out = await output(first);
		return {
			getClientExtensionResults: () => ({ prf: { results: { first: out } } })
		} as unknown as Credential;
	};
	return { host, state };
}

describe('the passkey wrap', () => {
	it('wraps every record and opens them again with the same credential', async () => {
		const key = authenticator('a');
		const prf = browserPrf(key.host)!;
		const store = await openStore('1');
		await store.put('old', bytes(1, 2));
		expect(await store.wrapWithPrf(prf)).toBe(true);
		await store.put('new', bytes(3));
		expect(store.wrapped()).toBe(true);
		const again = await openStore('1', { prf });
		expect(await again.get('old')).toEqual(bytes(1, 2));
		expect(await again.get('new')).toEqual(bytes(3));
	});

	it('stays locked without the credential, and when the authenticator is gone', async () => {
		const key = authenticator('a');
		const prf = browserPrf(key.host)!;
		const store = await openStore('1');
		await store.put('x', bytes(7));
		await store.wrapWithPrf(prf);
		await expect(openStore('1')).rejects.toMatchObject({ kind: 'locked' });
		key.state.present = false;
		await expect(openStore('1', { prf })).rejects.toBeInstanceOf(ChatStoreError);
		await expect(openStore('1', { prf })).rejects.toMatchObject({ kind: 'locked' });
		// The records are still there, sealed; coming back opens them.
		key.state.present = true;
		expect(await (await openStore('1', { prf })).get('x')).toEqual(bytes(7));
	});

	it('does not open under another credential', async () => {
		const prf = browserPrf(authenticator('a').host)!;
		const store = await openStore('1');
		await store.put('x', bytes(7));
		await store.wrapWithPrf(prf);
		const other = browserPrf(authenticator('b').host)!;
		// The store remembers the first credential; another authenticator derives a different key.
		const opened = await openStore('1', { prf: other });
		await expect(opened.get('x')).rejects.toMatchObject({ kind: 'unreadable' });
	});

	it('leaves the store in one layer where the authenticator has no PRF', async () => {
		const prf = browserPrf(authenticator('a', { prf: false }).host)!;
		const store = await openStore('1');
		await store.put('x', bytes(7));
		expect(await store.wrapWithPrf(prf)).toBe(false);
		expect(store.wrapped()).toBe(false);
		expect(await (await openStore('1')).get('x')).toEqual(bytes(7));
	});

	it('has no provider where the browser has no WebAuthn', () => {
		vi.stubGlobal('PublicKeyCredential', undefined);
		expect(browserPrf(authenticator('a').host)).toBeNull();
	});

	it('still reads a record a tab that opened before the wrap wrote in one layer', async () => {
		const prf = browserPrf(authenticator('a').host)!;
		const stale = await openStore('1');
		const store = await openStore('1');
		await store.wrapWithPrf(prf);
		await stale.put('late', bytes(5));
		const again = await openStore('1', { prf });
		expect(await again.get('late')).toEqual(bytes(5));
	});
});
