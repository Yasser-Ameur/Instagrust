// Passkey sign up: the identity is made as for a password sign up and its seed saved under the new
// user's id; a finish of unknown outcome is settled by a passkey sign in (DECISIONS Revision 26).
// No real authenticator is used: navigator.credentials is a stub.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Me } from '#lib/api/types.ts';
import { setMe } from '#lib/auth/session.svelte.ts';

const saved: { userId: string; seed: number[] }[] = [];
vi.mock('#lib/identity/store.ts', async (actual) => ({
	...(await actual<typeof import('#lib/identity/store.ts')>()),
	saveIdentitySeed: async (userId: string, seed: Uint8Array) => {
		saved.push({ userId, seed: [...seed] });
	}
}));
vi.mock('#lib/identity/create.ts', () => ({
	createIdentity: () => ({
		identity: { identity_key: 'KEY', escrow: 'ESCROW', escrow_salt: 'SALT' },
		seed: new Uint8Array(32).fill(7),
		recoveryKey: 'RECOVERYKEY'
	})
}));

const {
	passkeySignupFlow,
	SignupUnconfirmed,
	SignupExpired,
	RefusedAfterPasskey,
	OtherAccount,
	SettleRefused
} = await import('./flow.ts');
const { userIdFromOptions, toB64url, PasskeyCancelled } = await import('../webauthn.ts');
const {
	signupMessage,
	signInMessage,
	SIGNUP_EXPIRED,
	NOT_DISCOVERABLE_SIGNUP,
	USED_ELSEWHERE,
	NOT_ACCEPTED,
	LEFTOVER_PASSKEY
} = await import('../messages.ts');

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
const fields = {
	username: 'ada',
	birthYear: '1990',
	birthMonth: '04',
	terms: true,
	inviteCode: ''
};

function handle(id: bigint): string {
	const bytes = new Uint8Array(16);
	new DataView(bytes.buffer).setBigUint64(8, id);
	return toB64url(bytes);
}

function meOf(id: string): Me {
	return {
		user: { id, username: 'ada', display_name: '', avatar: null, is_private: false },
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
const failure = (status: number, code: string, extra?: Record<string, unknown>) =>
	json(status, { error: { code, message: code, extra } });

const creation = {
	challenge: 'AQID',
	rp: { id: 'localhost', name: 'localhost' },
	user: { id: handle(4242n), name: 'ada', displayName: 'ada' },
	pubKeyCredParams: [{ type: 'public-key', alg: -7 }]
};

type Route = (body: unknown) => Response | Promise<Response>;
let routes: Record<string, Route>;
let sent: { path: string; body: unknown }[];

function host(create?: () => Promise<unknown>) {
	return {
		PublicKeyCredential: function () {},
		navigator: {
			credentials: {
				create: create ?? (async () => ({ toJSON: () => ({ id: 'made', type: 'public-key' }) })),
				get: async () => ({ toJSON: () => ({ id: 'made', type: 'public-key' }) })
			} as unknown as CredentialsContainer
		}
	};
}

beforeEach(() => {
	saved.length = 0;
	sent = [];
	routes = {
		'/auth/signup/passkey/start': () => json(200, { challenge_id: 'sealed', options: creation }),
		'/auth/signup/passkey/finish': () =>
			json(201, { me: meOf('4242'), recovery_codes: ['AAAA-BBBB-CCCC'] }),
		'/auth/login/passkey/start': () =>
			json(200, { challenge_id: 'login', options: { challenge: 'AQID' } }),
		'/auth/login/passkey/finish': () => json(200, { me: meOf('4242') }),
		'/me/step-up/passkey/start': () =>
			json(200, { challenge_id: '9', options: { challenge: 'AQID' } }),
		'/me/step-up/passkey/finish': () => new Response(null, { status: 204 }),
		'/me/recovery-codes': () => json(200, { recovery_codes: ['NEW1-NEW2-NEW3'] })
	};
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		const path = url.replace('/api/v1', '');
		const body = init.body ? JSON.parse(String(init.body)) : undefined;
		sent.push({ path, body });
		return routes[path](body);
	});
});

afterEach(() => {
	vi.unstubAllGlobals();
	setMe(null);
});

const load = async () => ({}) as never;

describe('passkey sign up', () => {
	it('reads the minted user id from the user handle', () => {
		expect(userIdFromOptions(creation)).toBe('4242');
		expect(userIdFromOptions({ user: { id: 'AQID' } })).toBeNull();
	});

	it('sends the identity without a password, then saves the seed under the new user id', async () => {
		const flow = passkeySignupFlow(load, host());
		const result = await flow.submit(fields, meta);
		expect(sent[0]).toEqual({
			path: '/auth/signup/passkey/start',
			body: {
				username: 'ada',
				birth_month: '1990-04',
				terms_version: 3,
				invite_code: null,
				identity: { identity_key: 'KEY', escrow: 'ESCROW', escrow_salt: 'SALT' }
			}
		});
		expect(sent[1]).toEqual({
			path: '/auth/signup/passkey/finish',
			body: { challenge_id: 'sealed', credential: { id: 'made', type: 'public-key' } }
		});
		expect(saved).toEqual([{ userId: '4242', seed: new Array(32).fill(7) }]);
		expect(result.recoveryCodes).toEqual(['AAAA-BBBB-CCCC']);
		expect(result.recoveryKey).toBe('RECOVERYKEY');
	});

	it('sends no finish when the user cancels the passkey prompt', async () => {
		const flow = passkeySignupFlow(
			load,
			host(async () => {
				throw new DOMException('cancelled', 'NotAllowedError');
			})
		);
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(PasskeyCancelled);
		expect(sent.map((s) => s.path)).toEqual(['/auth/signup/passkey/start']);
		expect(saved).toEqual([]);
	});

	it('settles a 409 replay by a passkey sign in, saves the seed, and shows the kit without codes', async () => {
		routes['/auth/signup/passkey/finish'] = () => failure(409, 'conflict');
		const flow = passkeySignupFlow(load, host());
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(SignupUnconfirmed);
		expect(saved).toEqual([]);
		const kit = await flow.signIn();
		expect(saved).toEqual([{ userId: '4242', seed: new Array(32).fill(7) }]);
		expect(sent.at(-1)!.path).toBe('/auth/login/passkey/finish');
		expect(kit.recoveryCodes).toEqual([]);
		expect(kit.recoveryKey).toBe('RECOVERYKEY');
	});

	it('treats a lost reply like a replay, and never saves the seed for another account', async () => {
		routes['/auth/signup/passkey/finish'] = () => {
			throw new TypeError('Failed to fetch');
		};
		routes['/auth/login/passkey/finish'] = () => json(200, { me: meOf('5') });
		const flow = passkeySignupFlow(load, host());
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(SignupUnconfirmed);
		await expect(flow.signIn()).rejects.toBeInstanceOf(OtherAccount);
		expect(saved).toEqual([]);
	});

	it('never says the account was not created when the new passkey is refused at sign in', async () => {
		routes['/auth/signup/passkey/finish'] = () => failure(503, 'unavailable');
		routes['/auth/login/passkey/finish'] = () => failure(401, 'invalid_credentials');
		const flow = passkeySignupFlow(load, host());
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(SignupUnconfirmed);
		await expect(flow.signIn()).rejects.toBeInstanceOf(SettleRefused);
	});

	it('says the sign up took too long, in the words of Revision 26, on a 404', async () => {
		routes['/auth/signup/passkey/finish'] = () => failure(404, 'not_found');
		const flow = passkeySignupFlow(load, host());
		await expect(flow.submit(fields, meta)).rejects.toBeInstanceOf(SignupExpired);
		expect(SIGNUP_EXPIRED).toBe(
			"This sign up took too long and was not saved. Your device may now offer a passkey for this site that does not work; you can delete it in your device's passkey settings. Try again to sign up."
		);
	});

	it('explains a passkey the browser reports as not discoverable', async () => {
		routes['/auth/signup/passkey/finish'] = () =>
			failure(422, 'validation_failed', { reason: 'not_discoverable' });
		const flow = passkeySignupFlow(load, host());
		const e = await flow.submit(fields, meta).catch((x: unknown) => x);
		expect(e).toBeInstanceOf(RefusedAfterPasskey);
		expect(signupMessage((e as InstanceType<typeof RefusedAfterPasskey>).failure, meta, true)).toBe(
			NOT_DISCOVERABLE_SIGNUP
		);
	});

	it('names the passkey left on the device when the finish is refused for a taken name', () => {
		const taken = new ApiFailure('username_taken', 409, 'x');
		expect(signupMessage(taken, meta, true)).toMatch(/taken while you were signing up/);
		expect(signupMessage(taken, meta, true)).toContain(LEFTOVER_PASSKEY);
		expect(signupMessage(taken, meta, false)).not.toContain(LEFTOVER_PASSKEY);
	});
});

describe('passkey sign in failures', () => {
	it('asks to try again on a 409 replay or clock step, and names a 401 and a 429', () => {
		expect(signInMessage(new ApiFailure('conflict', 409, 'x'))).toBe(USED_ELSEWHERE);
		expect(signInMessage(new ApiFailure('invalid_credentials', 401, 'x'))).toBe(NOT_ACCEPTED);
		// A passkey only account has no password to fall back on.
		expect(NOT_ACCEPTED).toMatch(/password if you have one/);
		expect(signInMessage(new ApiFailure('rate_limited', 429, 'x', 120))).toBe(
			'Too many attempts. Try again in 2 minutes.'
		);
	});
});
