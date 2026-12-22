// A change whose resend the server keeps refusing (a rotation from a device since revoked, a
// clock the server does not accept, a key it refuses) would hold every later change in that
// browser. A reset may supersede it (DECISIONS Revision 46): the stuck record is kept, the reset
// gets a record of its own aimed at the same base, and each ends by the same two rules. Both aim
// at one seq, so the server lets one land, and nothing is dropped early.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from './fake-indexeddb.ts';
import { fakeModule, keyPair, publicOf } from './fake-mls.ts';
import { FakeServer, refusal } from './fake-server.ts';
import { identityChanges } from './change-store.ts';
import { identitySeed, saveIdentitySeed } from './store.ts';
import { resetIdentity } from './reset.ts';
import { rotateIdentity } from './rotate.ts';
import { IdentityChangeError, SENTENCES, settleIdentityChange, type ChangeKit } from './change.ts';

const USER = '7310000000000001';
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');

let server: FakeServer;
let old: { seed: Uint8Array; public: Uint8Array };
let kits: ChangeKit[];
let rotation: never | null;

beforeEach(async () => {
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
	old = keyPair();
	await saveIdentitySeed(USER, old.seed);
	server = new FakeServer(b64(old.public), 3);
	server.devices = {
		status: 200,
		body: [{ id: '101', name: 'phone', signature_key: b64(keyPair().public), state: 'active' }]
	};
	// The session's device was revoked: every copy of the rotation is refused 404.
	rotation = null;
	server.rotate = (body: never) => ((rotation = body), refusal(404, 'not_found'));
	server.install();
	kits = [];
});

afterEach(() => vi.unstubAllGlobals());

const io = () => ({
	userId: USER,
	password: 'pw',
	recoveryCode: null,
	module: async () => fakeModule(),
	showKit: async (kit: ChangeKit) => (kits.push(kit), true)
});
const failure = (p: Promise<unknown>) =>
	p.then(
		() => null,
		(e: unknown) => e as IdentityChangeError
	);
const stored = async () => b64(publicOf((await identitySeed(USER))!));
const kinds = async () => (await identityChanges(USER)).map((m) => m.kind);

async function stuckRotation() {
	expect((await failure(rotateIdentity('101', io())))?.kind).toBe('not_device');
	// Sent again with a fresh step up, refused the same way, the server still at the base.
	const e = await failure(rotateIdentity('101', io()));
	expect(e?.kind).toBe('not_device');
	expect(e?.stuck).toBe(true);
	expect(await kinds()).toEqual(['rotate']);
}

describe('a reset that supersedes a stuck change', () => {
	it('is offered only once the resend was refused at the base', async () => {
		server.rotate = () => refusal(503, 'unavailable');
		const e = await failure(rotateIdentity('101', io()));
		expect(e?.stuck).toBe(false);
	});

	it('without supersede, a reset only sends the stuck record again', async () => {
		await stuckRotation();
		await failure(resetIdentity(io()));
		expect(server.posts('/me/identity/reset')).toHaveLength(0);
		expect(server.posts('/me/identity/rotate')).toHaveLength(3);
	});

	it('lands: its seed is in place and the stuck rotation ends by rule (b)', async () => {
		await stuckRotation();
		await resetIdentity(io(), true);
		const reset = server.posts('/me/identity/reset');
		expect(reset).toHaveLength(1);
		expect(reset[0].body).toMatchObject({ expected_seq: 3, user_id: USER });
		expect(server.seq).toBe(4);
		expect(await stored()).toBe(server.key);
		expect(kits.map((k) => k.kind)).toEqual(['reset']);
		// The next settle (the page opening, or the next change) reads the server past the
		// rotation's base, at another key.
		expect(await kinds()).toEqual(['rotate']);
		await expect(settleIdentityChange(io())).resolves.toBe('dropped');
		expect(await kinds()).toEqual([]);
		expect(await stored()).toBe(server.key);
	});

	it('loses to the stuck rotation when its late copy lands first: the rotation wins', async () => {
		await stuckRotation();
		const late = rotation!;
		server.reset = (body: never) => {
			server.land(late);
			return server.landReset(body);
		};
		await resetIdentity(io(), true);
		expect(server.seq).toBe(4);
		expect(server.key).toBe(
			(late as { new_identity: { identity_key: string } }).new_identity.identity_key
		);
		expect(await stored()).toBe(server.key);
		expect(kits.map((k) => k.kind)).toEqual(['rotate']);
		expect(await kinds()).toEqual([]);
	});

	it('keeps the stuck record while the reset is still unanswered', async () => {
		await stuckRotation();
		server.reset = new TypeError('network down');
		await failure(resetIdentity(io(), true));
		expect(await kinds()).toEqual(['rotate', 'reset']);
		expect(await stored()).toBe(b64(old.public));
	});
});

describe('opening the page', () => {
	it('with no record in this browser, asks the server nothing', async () => {
		await expect(settleIdentityChange(io())).resolves.toBe('none');
		expect(server.requests).toEqual([]);
	});

	it('keeps the record when the check fails, so it can be checked again', async () => {
		await stuckRotation();
		server.escrow = new TypeError('network down');
		const e = await failure(settleIdentityChange(io()));
		expect(e).toBeInstanceOf(IdentityChangeError);
		expect(await kinds()).toEqual(['rotate']);
		server.escrow = null;
		await expect(settleIdentityChange(io())).resolves.toBe('waiting');
	});
});

describe('the sentences', () => {
	it('use no dash as sentence punctuation', () => {
		for (const text of Object.values(SENTENCES)) expect(text).not.toMatch(/ [-\u2013\u2014] /);
	});
});
