// No decision on a pending identity change rests on two requests (DECISIONS Revision 46): the
// escrow read that decides names its user, and an answer for any other user ends with the other
// account sentence and touches nothing. GET /me stays an early courtesy check only, so another
// tab that signs in between the two reads is caught by the read that decides.
import { pendingChange } from './pending-change.ts';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from './fake-indexeddb.ts';
import { fakeModule, keyPair, publicOf } from './fake-mls.ts';
import { FakeServer } from './fake-server.ts';
import { identitySeed, saveIdentitySeed } from './store.ts';
import { resetIdentity } from './reset.ts';
import { rotateIdentity } from './rotate.ts';
import { IdentityChangeError, settleIdentityChange, type ChangeKit } from './change.ts';

const USER = '7310000000000001';
const OTHER = '7310000000000002';
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');

let server: FakeServer;
let old: { seed: Uint8Array; public: Uint8Array };
let kits: ChangeKit[];

beforeEach(async () => {
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
	old = keyPair();
	await saveIdentitySeed(USER, old.seed);
	server = new FakeServer(b64(old.public), 3);
	server.devices = {
		status: 200,
		body: [{ id: '101', name: 'phone', signature_key: b64(keyPair().public), state: 'active' }]
	};
	server.install();
	kits = [];
});

afterEach(() => vi.unstubAllGlobals());

const showKit = async (kit: ChangeKit) => (kits.push(kit), true);
const resetIO = () => ({
	userId: USER,
	password: 'pw',
	recoveryCode: null,
	module: async () => fakeModule(),
	showKit
});
const failure = (p: Promise<unknown>) =>
	p.then(
		() => null,
		(e: unknown) => e as IdentityChangeError
	);
const stored = async () => b64(publicOf((await identitySeed(USER))!));

// The cookie becomes another user's after GET /me answered for USER: the escrow answers for the
// other user, with an identity that is neither the record's key nor its base.
function otherSignsInAfterMe() {
	server.me = { status: 200, body: { user: { id: USER } } };
	server.user = OTHER;
	server.key = b64(keyPair().public);
	server.seq = 9;
}

describe('the escrow read names the user', () => {
	it('a settle whose escrow answers for another user keeps the record and says so', async () => {
		server.reset = new TypeError('network down');
		await failure(resetIdentity(resetIO()));
		const kept = await pendingChange(USER);
		expect(kept).not.toBeNull();
		otherSignsInAfterMe();
		const e = await failure(settleIdentityChange({ userId: USER, showKit }));
		expect(e?.kind).toBe('other_user');
		expect(await pendingChange(USER)).toEqual(kept);
		expect(await stored()).toBe(b64(old.public));
		expect(kits).toEqual([]);
	});

	it('the settle after an answer keeps the record when the escrow answers for another user', async () => {
		server.reset = () => {
			otherSignsInAfterMe();
			return { status: 503 };
		};
		const e = await failure(resetIdentity(resetIO()));
		expect(e?.kind).toBe('other_user');
		const kept = await pendingChange(USER);
		expect(kept?.base).toEqual({ seq: 3, key: b64(old.public) });
		expect(await stored()).toBe(b64(old.public));
	});

	it('a new change is not aimed at another user identity', async () => {
		otherSignsInAfterMe();
		const e = await failure(rotateIdentity('101', { ...resetIO(), password: 'pw' }));
		expect(e?.kind).toBe('other_user');
		expect(server.posts('/me/identity/rotate')).toHaveLength(0);
		await expect(pendingChange(USER)).resolves.toBeNull();
	});
});
