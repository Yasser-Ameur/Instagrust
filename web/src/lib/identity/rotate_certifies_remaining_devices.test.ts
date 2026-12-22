// A rotation certifies under the new key every device that stays active (DESIGN 4.10.2 step 3):
// each active device once, none pending or revoked, for at most 14 days from now. A browser whose
// own device is not active is told so before anything is sent, and every refusal of the server
// is a fixed sentence (DECISIONS Revision 46).
import { pendingChange } from './pending-change.ts';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from './fake-indexeddb.ts';
import { fakeModule, keyPair, verifyCertificate } from './fake-mls.ts';
import { FakeServer, refusal } from './fake-server.ts';
import { identitySeed, saveIdentitySeed } from './store.ts';
import { rotateIdentity } from './rotate.ts';
import { IdentityChangeError, SENTENCES } from './change.ts';

const USER = '7310000000000001';
const DAY = 86_400_000;
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');
const unb64 = (text: string) => new Uint8Array(Buffer.from(text, 'base64'));

let server: FakeServer;
let old: { seed: Uint8Array; public: Uint8Array };
const keys = new Map<string, Uint8Array>();

function device(id: string, state: 'pending' | 'active' | 'revoked') {
	const key = keyPair().public;
	keys.set(id, key);
	return { id, name: `device ${id}`, signature_key: b64(key), state };
}

beforeEach(async () => {
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
	old = keyPair();
	await saveIdentitySeed(USER, old.seed);
	server = new FakeServer(b64(old.public), 7);
	server.devices = {
		status: 200,
		body: [
			device('101', 'active'),
			device('102', 'pending'),
			device('103', 'active'),
			device('104', 'revoked'),
			device('105', 'active')
		]
	};
	server.install();
});

afterEach(() => vi.unstubAllGlobals());

const io = (password: string | null = null) => ({
	userId: USER,
	password,
	module: async () => fakeModule(),
	showKit: async () => true
});

type Body = {
	new_identity: { identity_key: string };
	certificates: {
		device_id: string;
		issued_at_ms: number;
		expires_at_ms: number;
		certificate: string;
	}[];
};

describe('the certificates of a rotation', () => {
	it('certify each active device once under the new key, and no other', async () => {
		const before = Date.now();
		await rotateIdentity('103', io());
		const body = server.posts('/me/identity/rotate')[0].body as Body;
		const newKey = unb64(body.new_identity.identity_key);
		expect(body.certificates.map((c) => c.device_id).sort()).toEqual(['101', '103', '105']);
		for (const c of body.certificates) {
			expect(c.issued_at_ms).toBeGreaterThanOrEqual(before);
			expect(c.issued_at_ms).toBeLessThanOrEqual(Date.now());
			expect(c.expires_at_ms - c.issued_at_ms).toBeLessThanOrEqual(14 * DAY);
			expect(c.expires_at_ms).toBeGreaterThan(Date.now());
			const args = [
				USER,
				c.device_id,
				keys.get(c.device_id)!,
				c.issued_at_ms,
				c.expires_at_ms,
				unb64(c.certificate)
			] as const;
			expect(verifyCertificate(newKey, ...args)).toBe(true);
			expect(verifyCertificate(old.public, ...args)).toBe(false);
		}
	});

	it('sends nothing when this browser is not an active device of the account', async () => {
		for (const id of ['102', '104', '999']) {
			const e = await rotateIdentity(id, io()).catch((x: unknown) => x);
			expect(e).toBeInstanceOf(IdentityChangeError);
			expect((e as IdentityChangeError).kind).toBe('not_device');
		}
		expect(server.posts('/me/identity/rotate')).toHaveLength(0);
	});
});

describe('every refusal of the rotate route is a sentence', () => {
	const cases: [string, ReturnType<typeof refusal>, string][] = [
		['a session not bound to an active device', refusal(404, 'not_found'), 'not_device'],
		['a seq changed meanwhile', refusal(409, 'conflict', { identity_seq: 8 }), 'changed'],
		['a certificate refused', refusal(422, 'validation_failed'), 'clock'],
		['a step up needed', refusal(403, 'step_up_required'), 'step_up'],
		['a wrong password', refusal(401, 'invalid_credentials'), 'wrong_password'],
		['a session that ended', refusal(401, 'unauthenticated'), 'signed_out'],
		['a suspended account', refusal(403, 'forbidden'), 'forbidden']
	];
	for (const [what, answer, kind] of cases) {
		it(`${what}: ${kind}, the old seed kept, the record kept at its base`, async () => {
			server.rotate = answer;
			const e = (await rotateIdentity('101', io('pw')).catch((x: unknown) => x)) as Error;
			expect(e).toBeInstanceOf(IdentityChangeError);
			expect((e as IdentityChangeError).kind).toBe(kind);
			expect(e.message).toBe(SENTENCES[kind as keyof typeof SENTENCES]);
			expect(e.message).not.toContain('server words');
			expect(await identitySeed(USER)).toEqual(old.seed);
			// The server still stands at the base: an answer alone never drops the record.
			expect((await pendingChange(USER))?.base).toEqual({ seq: 7, key: b64(old.public) });
		});
	}

	it('a 429 tells the wait', async () => {
		server.rotate = { ...refusal(429, 'rate_limited'), headers: { 'Retry-After': '120' } };
		const e = (await rotateIdentity('101', io('pw')).catch((x: unknown) => x)) as Error;
		expect((e as IdentityChangeError).kind).toBe('rate');
		expect(e.message).toBe('Too many attempts. Try again in 2 minutes.');
		expect(await identitySeed(USER)).toEqual(old.seed);
	});

	it('no answer keeps the new seed pending and the old one in place', async () => {
		server.rotate = new TypeError('network down');
		const e = (await rotateIdentity('101', io()).catch((x: unknown) => x)) as Error;
		expect((e as IdentityChangeError).kind).toBe('unknown');
		expect(await identitySeed(USER)).toEqual(old.seed);
		const pending = await pendingChange(USER);
		expect(pending?.kind).toBe('rotate');
		const body = server.posts('/me/identity/rotate')[0].body as Body;
		expect(pending?.identityKey).toBe(body.new_identity.identity_key);
	});
});
