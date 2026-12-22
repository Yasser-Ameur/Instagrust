// A session younger than 24 hours needs one unused recovery code for a reset (DESIGN 4.10.2,
// Accounts::step_up_for_reset): the confirm step shows the code field then, and only then. The
// reset sends the code with the step up, maps every refusal to a sentence, and keeps what the user
// typed when it is refused.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { SessionView } from '#lib/api/types.ts';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { fakeModule, keyPair, publicOf } from '#lib/identity/fake-mls.ts';
import { FakeServer, refusal } from '#lib/identity/fake-server.ts';
import { identitySeed, saveIdentitySeed } from '#lib/identity/store.ts';
import { resetIdentity, sessionIsYoung } from '#lib/identity/reset.ts';
import {
	IdentityChangeError,
	SENTENCES,
	codeNeeded,
	type ChangeKit
} from '#lib/identity/change.ts';
import ResetConfirm from './ResetConfirm.svelte';

const HOUR = 3_600_000;
const NOW = Date.parse('2026-12-17T12:00:00Z');
const USER = '7310000000000001';
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');

function session(hoursAgo: number, current: boolean): SessionView {
	return {
		id: String(hoursAgo),
		created_at: new Date(NOW - hoursAgo * HOUR).toISOString(),
		last_seen_at: new Date(NOW).toISOString(),
		user_agent: 'x',
		current
	};
}

describe('sessionIsYoung', () => {
	it('is true under 24 hours from the creation of the current session', () => {
		expect(sessionIsYoung([session(100, false), session(23, true)], NOW, 24)).toBe(true);
		expect(sessionIsYoung([session(23.99, true)], NOW, 24)).toBe(true);
	});

	it('is false from 24 hours on, whatever the other sessions are', () => {
		expect(sessionIsYoung([session(1, false), session(24, true)], NOW, 24)).toBe(false);
		expect(sessionIsYoung([session(25, true)], NOW, 24)).toBe(false);
	});

	it('is unknown without the current session', () => {
		expect(sessionIsYoung([session(1, false)], NOW, 24)).toBeNull();
		expect(sessionIsYoung([], NOW, 24)).toBeNull();
	});
});

const offer = { password: true, passkey: false };
const codeInput = /<input[^>]*id="reset-code"/;

describe('the confirm step', () => {
	it('asks for a recovery code on a young session', () => {
		const html = render(ResetConfirm, {
			props: { young: true, offer, onreset: async () => {}, oncancel: () => {} }
		}).body;
		expect(html).toMatch(codeInput);
		expect(html).toMatch(/<label[^>]*for="reset-code"[^>]*>Recovery code<\/label>/);
		expect(html).toMatch(/<input[^>]*id="reset-code"[^>]*autocomplete="one-time-code"/);
		// And the step up under it.
		expect(html).toContain('Confirm it is you');
	});

	it('does not ask on a session a day old or more', () => {
		const html = render(ResetConfirm, {
			props: { young: false, offer, onreset: async () => {}, oncancel: () => {} }
		}).body;
		expect(html).not.toMatch(codeInput);
		expect(html).toContain('Confirm it is you');
	});

	it('asks, as optional, when the session age is unknown', () => {
		const html = render(ResetConfirm, {
			props: { young: null, hours: 24, offer, onreset: async () => {}, oncancel: () => {} }
		}).body;
		expect(html).toMatch(codeInput);
		expect(html).toContain('if this session is less than 24 hours old');
	});
});

describe('resetIdentity', () => {
	let server: FakeServer;
	let old: { seed: Uint8Array; public: Uint8Array };

	beforeEach(async () => {
		vi.stubGlobal('indexedDB', new FakeIndexedDB());
		old = keyPair();
		await saveIdentitySeed(USER, old.seed);
		server = new FakeServer(b64(old.public), 2);
		server.install();
	});

	afterEach(() => vi.unstubAllGlobals());

	const io = (password: string | null, recoveryCode: string | null, kits: ChangeKit[] = []) => ({
		userId: USER,
		password,
		recoveryCode,
		module: async () => fakeModule(),
		showKit: async (kit: ChangeKit) => (kits.push(kit), true)
	});

	it('sends the new identity with the password and the code, then replaces the seed', async () => {
		const kits: ChangeKit[] = [];
		await resetIdentity(io('pw', 'ABCD-EFGH-JKMN', kits));
		const [post] = server.posts('/me/identity/reset');
		const body = post.body as {
			new_identity: { identity_key: string; escrow: string; escrow_salt: string };
			password: string | null;
			recovery_code: string | null;
			expected_seq: number;
			user_id: string;
		};
		expect(Object.keys(body).sort()).toEqual([
			'expected_seq',
			'new_identity',
			'password',
			'recovery_code',
			'user_id'
		]);
		// Aimed at the seq read and the user it is for (DECISIONS Revision 46).
		expect(body.expected_seq).toBe(2);
		expect(body.user_id).toBe(USER);
		expect(body.password).toBe('pw');
		expect(body.recovery_code).toBe('ABCD-EFGH-JKMN');
		expect(b64(publicOf((await identitySeed(USER))!))).toBe(body.new_identity.identity_key);
		expect(kits).toMatchObject([{ kind: 'reset', earlier: false, storeFailure: null }]);
	});

	it('resets in a browser that holds no seed for the user', async () => {
		vi.stubGlobal('indexedDB', new FakeIndexedDB());
		await resetIdentity(io(null, null));
		expect(await identitySeed(USER)).not.toBeNull();
	});

	const cases: [string, ReturnType<typeof refusal>, string | null, string][] = [
		['a wrong password', refusal(401, 'invalid_credentials'), null, 'wrong_password'],
		['a wrong or used code', refusal(401, 'invalid_credentials'), 'AAAA-AAAA-AAAA', 'wrong_secret'],
		['a young session without a code', refusal(403, 'step_up_required'), null, 'code_needed'],
		['a session that ended', refusal(401, 'unauthenticated'), null, 'signed_out'],
		['a key refused', refusal(422, 'validation_failed'), null, 'refused'],
		['a change meanwhile', refusal(409, 'conflict'), null, 'changed'],
		// Two resets raced: the losing one's code was spent before its 409 (ADR-49).
		['a reset that lost a race', refusal(409, 'conflict'), 'ABCD-EFGH-JKMN', 'changed_code']
	];
	for (const [what, answer, code, kind] of cases) {
		it(`${what}: ${kind}, and the old seed kept`, async () => {
			server.reset = answer;
			const e = (await resetIdentity(io('pw', code)).catch((x: unknown) => x)) as Error;
			expect(e).toBeInstanceOf(IdentityChangeError);
			expect((e as IdentityChangeError).kind).toBe(kind);
			expect(e.message).toBe(
				kind === 'code_needed' ? codeNeeded(null) : SENTENCES[kind as keyof typeof SENTENCES]
			);
			expect(await identitySeed(USER)).toEqual(old.seed);
		});
	}

	it('a passkey step up that ran out asks for the step up again', async () => {
		server.reset = refusal(403, 'step_up_required');
		const e = (await resetIdentity(io(null, 'ABCD-EFGH-JKMN')).catch((x: unknown) => x)) as Error;
		expect((e as IdentityChangeError).kind).toBe('step_up');
	});

	it('a 429 tells the wait', async () => {
		server.reset = { ...refusal(429, 'rate_limited'), headers: { 'Retry-After': '30' } };
		const e = (await resetIdentity(io('pw', 'ABCD-EFGH-JKMN')).catch((x: unknown) => x)) as Error;
		expect((e as IdentityChangeError).kind).toBe('rate');
		expect(e.message).toBe('Too many attempts. Try again in 30 seconds.');
	});
});
