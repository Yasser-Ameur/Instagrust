// A passkey sign up whose finish was sent keeps its identity until the outcome is known
// (DECISIONS Revision 33): written to the seed store under the minted user id before the finish
// leaves, completed by any later passkey sign in as that id, and dropped only on an answer that
// proves no account was made, or after 30 days. Runs on the real seed store over an in-memory
// IndexedDB. No real authenticator is used: navigator.credentials is a stub.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Me } from '#lib/api/types.ts';
import { setMe } from '#lib/auth/session.svelte.ts';
import { FakeIndexedDB, bytesOf, containsBytes } from '#lib/identity/fake-indexeddb.ts';

const SEED = new Uint8Array(32).fill(7);
vi.mock('#lib/identity/create.ts', () => ({
	createIdentity: () => ({
		identity: { identity_key: 'KEY', escrow: 'ESCROW', escrow_salt: 'SALT' },
		seed: new Uint8Array(32).fill(7),
		recoveryKey: 'RECOVERYKEY0123456789'
	})
}));

const { passkeySignupFlow, SignupUnconfirmed, RefusedAfterPasskey, OtherAccount, SettleRefused } =
	await import('./flow.ts');
const { completePending, pendingSignups, PENDING_DAYS } = await import('../pending.ts');
const { identitySeed, pendingIdentity, savePendingIdentity } =
	await import('#lib/identity/store.ts');
const { toB64url } = await import('../webauthn.ts');

function handle(id: bigint): string {
	const bytes = new Uint8Array(16);
	new DataView(bytes.buffer).setBigUint64(8, id);
	return toB64url(bytes);
}

function meOf(id: string): Me {
	return {
		user: { id, username: 'u' + id, display_name: '', avatar: null, is_private: false },
		role: 'user',
		is_minor: false,
		settings: {
			feed_mode_default: 'ranked',
			reels_mode_default: 'ranked',
			is_private: false,
			show_activity: true
		},
		bio: '',
		pending_deletion_at: null,
		has_password: false,
		security_events_since_last_seen: 0
	};
}

const json = (status: number, body: unknown) =>
	new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const failure = (status: number, code: string) => json(status, { error: { code, message: code } });

const meta = {
	product_name: 'x',
	source_url: 'https://example.org',
	licence: 'AGPL-3.0' as const,
	terms_version: 3,
	min_age: 16,
	signup_mode: 'open' as const,
	chat_enabled: true,
	video_enabled: true,
	ranked_enabled: true,
	instants_archive_days: 365,
	public_media_prefix: '/m/'
};
const fields = { username: 'hb', birthYear: '1990', birthMonth: '04', terms: true, inviteCode: '' };
const creation = {
	challenge: 'AQID',
	rp: { id: 'localhost', name: 'localhost' },
	user: { id: handle(4242n), name: 'hb', displayName: 'hb' },
	pubKeyCredParams: [{ type: 'public-key', alg: -7 }]
};

type Route = () => Response | Promise<Response>;
let routes: Record<string, Route>;
let idb: FakeIndexedDB;

const win = {
	PublicKeyCredential: function () {},
	navigator: {
		credentials: {
			create: async () => ({ toJSON: () => ({ id: 'made', type: 'public-key' }) }),
			get: async () => ({ toJSON: () => ({ id: 'made', type: 'public-key' }) })
		} as unknown as CredentialsContainer
	}
};
const load = async () => ({}) as never;

beforeEach(() => {
	idb = new FakeIndexedDB();
	vi.stubGlobal('indexedDB', idb);
	routes = {
		'/auth/signup/passkey/start': () => json(200, { challenge_id: 'sealed', options: creation }),
		'/auth/signup/passkey/finish': () => json(201, { me: meOf('4242'), recovery_codes: ['C'] }),
		'/auth/login/passkey/start': () =>
			json(200, { challenge_id: 'login', options: { challenge: 'AQID' } }),
		'/auth/login/passkey/finish': () => json(200, { me: meOf('4242') })
	};
	vi.stubGlobal('fetch', async (url: string) => routes[url.replace('/api/v1', '')]());
});

afterEach(() => {
	vi.unstubAllGlobals();
	setMe(null);
});

const seedOf = async (id: string) => {
	const s = await identitySeed(id);
	return s ? [...s] : null;
};

describe('an unconfirmed passkey sign up', () => {
	it('keeps B when the reply is lost and the settle reaches A, and completes on the sign in as B', async () => {
		// The finish commits account B (4242) and its reply is dropped.
		routes['/auth/signup/passkey/finish'] = () => {
			throw new TypeError('Failed to fetch');
		};
		const flow = passkeySignupFlow(load, win);
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(SignupUnconfirmed);
		// The user picks an older passkey: account A.
		routes['/auth/login/passkey/finish'] = () => json(200, { me: meOf('5') });
		await expect(flow.signIn()).rejects.toBeInstanceOf(OtherAccount);
		expect(await seedOf('5')).toBeNull();
		expect(await pendingIdentity('4242')).not.toBeNull();
		// Offered again, the user picks B's passkey.
		routes['/auth/login/passkey/finish'] = () => json(200, { me: meOf('4242') });
		const kit = await flow.signIn();
		expect(kit.me.user.id).toBe('4242');
		expect(kit.recoveryKey).toBe('RECOVERYKEY0123456789');
		expect(kit.recoveryCodes).toEqual([]);
		expect(await seedOf('4242')).toEqual([...SEED]);
		expect(await pendingIdentity('4242')).toBeNull();
	});

	it('keeps the identity when the settle passkey is refused, and offers the sign in again', async () => {
		routes['/auth/signup/passkey/finish'] = () => failure(503, 'unavailable');
		const flow = passkeySignupFlow(load, win);
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(SignupUnconfirmed);
		routes['/auth/login/passkey/finish'] = () => failure(401, 'invalid_credentials');
		await expect(flow.signIn()).rejects.toBeInstanceOf(SettleRefused);
		expect(await pendingIdentity('4242')).not.toBeNull();
		routes['/auth/login/passkey/finish'] = () => json(200, { me: meOf('4242') });
		expect((await flow.signIn()).recoveryKey).toBe('RECOVERYKEY0123456789');
		expect(await seedOf('4242')).toEqual([...SEED]);
	});

	it('treats a 2xx whose body cannot be read as unconfirmed, not as a refusal', async () => {
		routes['/auth/signup/passkey/finish'] = () => new Response('<html>', { status: 201 });
		const flow = passkeySignupFlow(load, win);
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(SignupUnconfirmed);
		expect(await pendingIdentity('4242')).not.toBeNull();
	});

	it('survives a reload during the finish: a later passkey sign in as B completes it', async () => {
		let sentFinish = false;
		routes['/auth/signup/passkey/finish'] = () => {
			sentFinish = true;
			return new Promise<Response>(() => {});
		};
		void passkeySignupFlow(load, win).submit(fields, meta);
		await vi.waitFor(() => expect(sentFinish).toBe(true));
		// The page is gone; only the seed store is left. Another sign in completes nothing.
		expect(await completePending(meOf('5'))).toBeNull();
		const kit = await completePending(meOf('4242'));
		expect(kit?.recoveryKey).toBe('RECOVERYKEY0123456789');
		expect(kit?.recoveryCodes).toEqual([]);
		expect(await seedOf('4242')).toEqual([...SEED]);
		expect(await completePending(meOf('4242'))).toBeNull();
	});

	it('saves nothing under a 201 that names another user than the one minted', async () => {
		routes['/auth/signup/passkey/finish'] = () =>
			json(201, { me: meOf('9999'), recovery_codes: ['C'] });
		const flow = passkeySignupFlow(load, win);
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(SignupUnconfirmed);
		expect(await seedOf('9999')).toBeNull();
		expect(await pendingIdentity('4242')).not.toBeNull();
	});

	it('drops the identity on an answer that proves no account was made', async () => {
		routes['/auth/signup/passkey/finish'] = () => failure(422, 'validation_failed');
		const flow = passkeySignupFlow(load, win);
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(RefusedAfterPasskey);
		expect(await pendingIdentity('4242')).toBeNull();
		expect(idb.records().size).toBe(0);
	});

	it('drops the pending record once the sign up is confirmed', async () => {
		const result = await passkeySignupFlow(load, win).submit(fields, meta);
		expect(result.recoveryCodes).toEqual(['C']);
		expect(await seedOf('4242')).toEqual([...SEED]);
		expect(await pendingIdentity('4242')).toBeNull();
	});

	it('keeps the seed and the recovery key only encrypted, and drops a record after 30 days', async () => {
		const now = Date.parse('2026-12-13T00:00:00Z');
		await savePendingIdentity('4242', SEED, 'RECOVERYKEY0123456789', now);
		for (const bytes of idb.allValues().flatMap(bytesOf)) {
			expect(containsBytes(bytes, SEED)).toBe(false);
			expect(containsBytes(bytes, new TextEncoder().encode('RECOVERYKEY0123456789'))).toBe(false);
		}
		expect(await pendingSignups(now + (PENDING_DAYS - 1) * 86_400_000)).toBe(1);
		expect(await pendingSignups(now + PENDING_DAYS * 86_400_000 + 1)).toBe(0);
		expect(await pendingIdentity('4242')).toBeNull();
	});
});
