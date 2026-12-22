import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB, bytesOf, containsBytes } from '#lib/identity/fake-indexeddb.ts';
import { createIdentity } from '#lib/identity/create.ts';
import { identitySeed } from '#lib/identity/store.ts';
import type { IdentityModule } from '#lib/identity/wasm.ts';
import type { Me, Meta } from '#lib/api/types.ts';
import {
	IdentityFailure,
	LEAVE_PENDING,
	unconfirmed,
	UnconfirmedSignup,
	signupFlow,
	type SignupFields
} from './signup.ts';

const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');
const unb64 = (text: string) => new Uint8Array(Buffer.from(text, 'base64'));

// A stand in for the sn-mls wasm module with the return encodings of the crate's table: JSON
// for generate_identity and new_identity_escrow, a bare string for the recovery key, bytes for
// recovery_key_parse. It records every secret it hands out so the test can look for them.
function fakeModule(sizes = { seed: 32, escrow: 48, salt: 16 }) {
	const issued = { seeds: [] as string[], publics: [] as string[], keys: [] as string[] };
	const keyBytes = new Map<string, Uint8Array>();
	const seen: Uint8Array[] = [];
	const mod: IdentityModule = {
		generate_identity() {
			const seed = b64(crypto.getRandomValues(new Uint8Array(sizes.seed)));
			const pub = b64(crypto.getRandomValues(new Uint8Array(32)));
			issued.seeds.push(seed);
			issued.publics.push(pub);
			return JSON.stringify({ seed, public: pub });
		},
		recovery_key_generate() {
			const alphabet = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
			const raw = crypto.getRandomValues(new Uint8Array(51));
			const key = '1' + [...raw].map((b) => alphabet[b % 32]).join('');
			keyBytes.set(key, crypto.getRandomValues(new Uint8Array(32)));
			issued.keys.push(key);
			return key;
		},
		recovery_key_parse(text: string) {
			const bytes = keyBytes.get(text);
			if (!bytes) throw new Error('not a recovery key');
			return new Uint8Array(bytes);
		},
		new_identity_escrow(seed: Uint8Array) {
			seen.push(seed);
			return JSON.stringify({
				escrow: b64(crypto.getRandomValues(new Uint8Array(sizes.escrow))),
				escrow_salt: b64(crypto.getRandomValues(new Uint8Array(sizes.salt)))
			});
		}
	};
	return { mod, issued, keyBytes, seen };
}

const meta: Meta = {
	product_name: 'Example',
	source_url: 'https://code.example.org/snd',
	licence: 'AGPL-3.0',
	terms_version: 3,
	min_age: 16,
	signup_mode: 'open',
	chat_enabled: true,
	video_enabled: true,
	ranked_enabled: true,
	instants_archive_days: 365,
	public_media_prefix: '/m/'
};

const me: Me = {
	user: {
		id: '7310000000000001',
		username: 'ada',
		display_name: '',
		avatar: null,
		is_private: false
	},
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
	has_password: true,
	security_events_since_last_seen: 0
};

const codes = Array.from({ length: 10 }, (_, i) => `ABCD-EFGH-JK${i}${i}`);

const fields: SignupFields = {
	username: 'ada',
	password: 'correct horse battery',
	birthYear: '1990',
	birthMonth: '04',
	terms: true,
	inviteCode: ''
};

type Sent = { url: string; method: string; raw: string; body: Record<string, unknown> | null };
type Answer = Response | Error | ((sent: Sent[]) => Response);

// Answers each request with the next entry: a Response, an Error to throw (a lost reply), or a
// function of the requests sent so far.
function stubFetch(answers: Answer[]): Sent[] {
	const sent: Sent[] = [];
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		const raw = init.body === undefined ? '' : String(init.body);
		sent.push({ url, method: init.method ?? 'GET', raw, body: raw ? JSON.parse(raw) : null });
		const next = answers.shift();
		if (next === undefined) throw new Error(`unexpected request ${url}`);
		if (next instanceof Error) throw next;
		return typeof next === 'function' ? next(sent) : next;
	});
	return sent;
}

function jsonResponse(status: number, body: unknown): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json' }
	});
}

const created = () => jsonResponse(201, { me, recovery_codes: codes });
const failed = (status: number, code: string, message: string) =>
	jsonResponse(status, { error: { code, message } });
const lost = () => new TypeError('Failed to fetch');

let idb: FakeIndexedDB;

beforeEach(() => {
	idb = new FakeIndexedDB();
	vi.stubGlobal('indexedDB', idb);
});

afterEach(() => {
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe('sign up sends the identity', () => {
	it('posts exactly the body of DESIGN 4.4.3 with the IdentityUpload of 4.4.2', async () => {
		const { mod, issued } = fakeModule();
		const sent = stubFetch([created()]);
		await signupFlow(async () => mod).submit(fields, meta);

		expect(sent).toHaveLength(1);
		expect(sent[0].url).toBe('/api/v1/auth/signup/password');
		expect(sent[0].method).toBe('POST');
		const body = sent[0].body!;
		expect(Object.keys(body).sort()).toEqual([
			'birth_month',
			'identity',
			'invite_code',
			'password',
			'terms_version',
			'username'
		]);
		expect(body.username).toBe('ada');
		expect(body.password).toBe('correct horse battery');
		expect(body.birth_month).toBe('1990-04');
		expect(body.terms_version).toBe(3);
		expect(body.invite_code).toBeNull();
		const identity = body.identity as Record<string, string>;
		expect(Object.keys(identity).sort()).toEqual(['escrow', 'escrow_salt', 'identity_key']);
		expect(identity.identity_key).toBe(issued.publics[0]);
		expect(unb64(identity.identity_key)).toHaveLength(32);
		expect(unb64(identity.escrow)).toHaveLength(48);
		expect(unb64(identity.escrow_salt)).toHaveLength(16);
	});

	it('saves the seed under the new user id and never sends it or the recovery key', async () => {
		const { mod, issued, keyBytes } = fakeModule();
		const sent = stubFetch([created()]);
		const result = await signupFlow(async () => mod).submit(fields, meta);

		const [seed] = issued.seeds;
		const [key] = issued.keys;
		expect(sent[0].raw).not.toContain(seed);
		expect(sent[0].raw).not.toContain(key);
		expect(sent[0].raw).not.toContain(b64(keyBytes.get(key)!));
		expect(await identitySeed(me.user.id)).toEqual(unb64(seed));
		expect(await identitySeed('7310000000000002')).toBeNull();
		expect(result.storeFailure).toBeNull();
		expect(result.recoveryKey).toBe(key);
		expect(result.recoveryCodes).toEqual(codes);
		expect(result.me).toEqual(me);
	});

	it('stores no byte of the recovery key, as text or as key bytes', async () => {
		const { mod, issued, keyBytes } = fakeModule();
		stubFetch([created()]);
		await signupFlow(async () => mod).submit(fields, meta);
		const [key] = issued.keys;
		const needles = [
			keyBytes.get(key)!,
			new TextEncoder().encode(key),
			new TextEncoder().encode(key.slice(0, 16))
		];
		const stored = idb.allValues().flatMap(bytesOf);
		expect(stored.length).toBeGreaterThan(0);
		for (const bytes of stored)
			for (const needle of needles) expect(containsBytes(bytes, needle)).toBe(false);
	});

	it('sends the invite code in invite mode', async () => {
		const { mod } = fakeModule();
		const sent = stubFetch([created()]);
		await signupFlow(async () => mod).submit(
			{ ...fields, inviteCode: 'ABCD-EFGH-JKMN-PQRS' },
			{ ...meta, signup_mode: 'invite' }
		);
		expect(sent[0].body!.invite_code).toBe('ABCD-EFGH-JKMN-PQRS');
	});

	it('draws a new identity and recovery key after a refusal', async () => {
		const { mod, issued } = fakeModule();
		const sent = stubFetch([failed(409, 'username_taken', 'that username is taken'), created()]);
		const flow = signupFlow(async () => mod);
		await expect(flow.submit(fields, meta)).rejects.toMatchObject({ code: 'username_taken' });
		expect(flow.pending).toBe(false);
		await flow.submit({ ...fields, username: 'ada2' }, meta);
		expect(new Set(issued.seeds).size).toBe(2);
		expect(new Set(issued.keys).size).toBe(2);
		const keysSent = sent.map((s) => (s.body!.identity as Record<string, string>).identity_key);
		expect(new Set(keysSent).size).toBe(2);
	});

	it('keeps no seed from a refused sign up', async () => {
		const { mod } = fakeModule();
		stubFetch([failed(403, 'under_minimum_age', 'you are below the minimum age')]);
		await expect(signupFlow(async () => mod).submit(fields, meta)).rejects.toMatchObject({
			code: 'under_minimum_age'
		});
		expect(idb.allValues()).toEqual([]);
	});

	it('reports a seed it could not store, after the account exists', async () => {
		const { mod } = fakeModule();
		stubFetch([created()]);
		idb.failWrites = new DOMException('quota', 'QuotaExceededError');
		const result = await signupFlow(async () => mod).submit(fields, meta);
		expect(result.storeFailure).toBe('quota');
		expect(result.recoveryKey).toHaveLength(52);
	});
});

describe('a lost sign up reply', () => {
	// The server answers a repeat of the same sign up with 201 for 10 minutes (the idempotent
	// contract), so the page only resends the same body and never signs in on its own.
	it('keeps the identity, says so, and resends the same body', async () => {
		const { mod, issued } = fakeModule();
		const sent = stubFetch([lost(), created()]);
		const flow = signupFlow(async () => mod);
		const first = await flow.submit(fields, meta).catch((e: unknown) => e);
		expect(first).toBeInstanceOf(UnconfirmedSignup);
		expect((first as Error).message).toBe(unconfirmed(null));
		expect(flow.pending).toBe(true);
		const second = flow.submit(fields, meta);
		await expect(second).resolves.toBeDefined();
		const result = await second;
		expect(sent[1].raw).toBe(sent[0].raw);
		expect(issued.seeds).toHaveLength(1);
		expect(result.recoveryCodes).toEqual(codes);
		expect(await identitySeed(me.user.id)).toEqual(unb64(issued.seeds[0]));
		expect(flow.pending).toBe(false);
	});

	it('tells the user the account may exist and how long a retry can complete it', () => {
		expect(unconfirmed(10)).toBe(
			'We could not confirm your account, and it may already exist. Check your connection and press Try again within 10 minutes of sending to complete it. If you leave or reload this page, it can no longer be completed and the username will show as taken.'
		);
	});

	it('treats a 5xx after sending as unconfirmed too', async () => {
		const { mod } = fakeModule();
		stubFetch([failed(503, 'unavailable', 'busy')]);
		const flow = signupFlow(async () => mod);
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(UnconfirmedSignup);
		expect(flow.pending).toBe(true);
	});

	it('says taken after a 409 on the resend, discards the identity, and never signs in', async () => {
		const { mod } = fakeModule();
		const sent = stubFetch([lost(), failed(409, 'username_taken', 'that username is taken')]);
		const flow = signupFlow(async () => mod);
		await flow.submit(fields, meta).catch(() => {});
		await expect(flow.submit(fields, meta)).rejects.toMatchObject({ code: 'username_taken' });
		expect(sent.map((s) => s.url)).toEqual([
			'/api/v1/auth/signup/password',
			'/api/v1/auth/signup/password'
		]);
		expect(flow.pending).toBe(false);
		expect(idb.allValues()).toEqual([]);
	});

	it('draws a new identity after a resend was refused', async () => {
		const { mod, issued } = fakeModule();
		stubFetch([lost(), failed(409, 'username_taken', 'x'), created()]);
		const flow = signupFlow(async () => mod);
		await flow.submit(fields, meta).catch(() => {});
		await flow.submit(fields, meta).catch(() => {});
		await expect(flow.submit({ ...fields, username: 'ada2' }, meta)).resolves.toBeDefined();
		expect(new Set(issued.seeds).size).toBe(2);
	});

	it('says taken at once for a 409 on the first try, with one request', async () => {
		const { mod } = fakeModule();
		const sent = stubFetch([failed(409, 'username_taken', 'that username is taken')]);
		const flow = signupFlow(async () => mod);
		await expect(flow.submit(fields, meta)).rejects.toMatchObject({ code: 'username_taken' });
		expect(sent).toHaveLength(1);
	});
});

describe('the identity module answers a wrong shape', () => {
	const cases: [string, IdentityModule][] = [
		['a 31 byte seed', fakeModule({ seed: 31, escrow: 48, salt: 16 }).mod],
		['a 47 byte escrow', fakeModule({ seed: 32, escrow: 47, salt: 16 }).mod],
		['a 15 byte salt', fakeModule({ seed: 32, escrow: 48, salt: 15 }).mod],
		['output that is not JSON', { ...fakeModule().mod, generate_identity: () => 'not json' }]
	];
	for (const [name, mod] of cases) {
		it(`sends nothing for ${name}`, async () => {
			const fetch = vi.fn();
			vi.stubGlobal('fetch', fetch);
			await expect(signupFlow(async () => mod).submit(fields, meta)).rejects.toBeInstanceOf(
				IdentityFailure
			);
			expect(fetch).not.toHaveBeenCalled();
		});
	}

	it('zeroes the seed when the escrow is refused', () => {
		const { mod, seen } = fakeModule({ seed: 32, escrow: 47, salt: 16 });
		expect(() => createIdentity(mod)).toThrow();
		expect(seen).toHaveLength(1);
		expect([...seen[0]].every((b) => b === 0)).toBe(true);
	});
});

describe('signupFlow itself leaves no secret behind', () => {
	// The page level check (history.state, the URL and storage after a real sign up in the
	// browser) is in the browser probe: the repository has no DOM test environment.
	function memoryStorage(): Storage {
		const map = new Map<string, string>();
		return {
			get length() {
				return map.size;
			},
			clear: () => map.clear(),
			getItem: (k) => map.get(k) ?? null,
			key: (i) => [...map.keys()][i] ?? null,
			removeItem: (k) => void map.delete(k),
			setItem: (k, v) => void map.set(k, String(v))
		};
	}

	it('writes nothing to web storage or cookies and logs nothing secret', async () => {
		const local = memoryStorage();
		const session = memoryStorage();
		const doc = { cookie: '' };
		vi.stubGlobal('localStorage', local);
		vi.stubGlobal('sessionStorage', session);
		vi.stubGlobal('document', doc);
		const logged: string[] = [];
		for (const level of ['log', 'info', 'warn', 'error', 'debug'] as const) {
			vi.spyOn(console, level).mockImplementation((...args: unknown[]) => {
				logged.push(args.map(String).join(' '));
			});
		}
		const { mod, issued, keyBytes } = fakeModule();
		stubFetch([created(), failed(409, 'username_taken', 'that username is taken')]);
		await signupFlow(async () => mod).submit(fields, meta);
		const failure = await signupFlow(async () => mod)
			.submit(fields, meta)
			.catch((e: Error) => e);
		const secrets = [
			...issued.seeds,
			...issued.keys,
			...issued.keys.map((k) => b64(keyBytes.get(k)!)),
			...issued.seeds.map((s) => Buffer.from(s, 'base64').toString('hex'))
		];
		expect(local.length).toBe(0);
		expect(session.length).toBe(0);
		expect(doc.cookie).toBe('');
		const places = [logged.join('\n'), String(failure), (failure as Error).stack ?? ''];
		for (const place of places) for (const secret of secrets) expect(place).not.toContain(secret);
	});
});

describe('leaving while the outcome is unknown', () => {
	it('asks first, in words that say what is lost', () => {
		expect(LEAVE_PENDING).toBe(
			'Your account may already exist and is not confirmed yet. If you leave, it can no longer be completed from this page and the username will show as taken. Leave anyway?'
		);
	});
});
