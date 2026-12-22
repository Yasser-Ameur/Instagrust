// The order of an identity change (DECISIONS Revision 46): the new seed and recovery key are
// kept in a record of their own, with the base it was aimed at, before the request leaves; the
// user's seed record is replaced only once the server holds the new key, and the kept record
// goes once the kit is confirmed. A change whose answer was lost is settled by asking the
// server which identity it holds.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from './fake-indexeddb.ts';
import { fakeModule, keyPair } from './fake-mls.ts';
import { FakeServer } from './fake-server.ts';
import {
	identityChanges,
	replaceIdentitySeedFrom,
	saveIdentityChange,
	setAsideIdentityChange
} from './change-store.ts';
import { pendingChange } from './pending-change.ts';
import { identitySeed, saveIdentitySeed } from './store.ts';
import { rotateIdentity } from './rotate.ts';
import { settleIdentityChange, type ChangeKit } from './change.ts';

const USER = '7310000000000001';
const OTHER = '7310000000000002';
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');

let idb: FakeIndexedDB;
let server: FakeServer;
let old: { seed: Uint8Array; public: Uint8Array };

beforeEach(async () => {
	idb = new FakeIndexedDB();
	vi.stubGlobal('indexedDB', idb);
	old = keyPair();
	await saveIdentitySeed(USER, old.seed);
	server = new FakeServer(b64(old.public), 3);
	server.devices = {
		status: 200,
		body: [{ id: '101', name: 'a', signature_key: b64(keyPair().public), state: 'active' }]
	};
	server.install();
});

afterEach(() => vi.unstubAllGlobals());

describe('replaceIdentitySeedFrom', () => {
	it('replaces the user record with the record seed, with the same sealing as a save, and no other', async () => {
		const other = keyPair();
		await saveIdentitySeed(OTHER, other.seed);
		const otherRecord = structuredClone(idb.records().get(OTHER));
		const next = await pending();
		await expect(replaceIdentitySeedFrom('change:' + USER + ':1', USER, next.seed)).resolves.toBe(
			true
		);
		expect(await identitySeed(USER)).toEqual(next.seed);
		expect(idb.records().get(OTHER)).toEqual(otherRecord);
		expect(await identitySeed(OTHER)).toEqual(other.seed);
		// Sealed under the user id: moved under another id it no longer opens.
		idb.setRecord(OTHER, idb.records().get(USER));
		await expect(identitySeed(OTHER)).rejects.toMatchObject({ kind: 'unreadable' });
	});

	it('writes nothing once the record is gone', async () => {
		const next = keyPair();
		await expect(replaceIdentitySeedFrom('change:' + USER + ':1', USER, next.seed)).resolves.toBe(
			false
		);
		expect(await identitySeed(USER)).toEqual(old.seed);
	});
});

// A record aimed at the server's identity at seq 3, as a change sent from there leaves it.
async function pending(kind: 'rotate' | 'reset' = 'rotate', supersedes: string[] = []) {
	const next = keyPair();
	await saveIdentityChange(
		{
			userId: USER,
			kind,
			seed: next.seed,
			recoveryKey: '0ABC',
			identityKey: b64(next.public),
			base: { seq: 3, key: b64(old.public) },
			request: { new_identity: { identity_key: b64(next.public) } }
		},
		supersedes
	);
	return next;
}

const confirm = async () => true;

describe('the record kept while a change is unconfirmed', () => {
	it('is written before the request leaves, aimed at the base read', async () => {
		let during: Promise<unknown> = Promise.resolve('not asked');
		let seedDuring: Promise<Uint8Array | null> = Promise.resolve(null);
		server.rotate = (body: never) => {
			during = pendingChange(USER);
			seedDuring = identitySeed(USER);
			return server.land(body);
		};
		await rotateIdentity('101', {
			userId: USER,
			password: null,
			module: async () => fakeModule(),
			showKit: confirm
		});
		expect(await during).toMatchObject({
			kind: 'rotate',
			userId: USER,
			base: { seq: 3, key: b64(old.public) }
		});
		expect(await seedDuring).toEqual(old.seed);
		await expect(pendingChange(USER)).resolves.toBeNull();
	});

	it('is refused while another record of the user waits, unless it supersedes that one', async () => {
		const first = await pending();
		const before = idb.records().get('change:' + USER + ':1');
		await expect(pending()).rejects.toMatchObject({ kind: 'conflict' });
		expect(idb.records().get('change:' + USER + ':1')).toEqual(before);
		await pending('reset', ['change:' + USER + ':1']);
		expect((await identityChanges(USER)).map((m) => [m.name, m.identityKey])).toEqual([
			['change:' + USER + ':1', b64(first.public)],
			['change:' + USER + ':2', expect.any(String)]
		]);
	});

	it('finishes when the server holds its key: the tab died between the 2xx and the replace', async () => {
		const next = await pending();
		server.key = b64(next.public);
		server.seq = 4;
		const kits: ChangeKit[] = [];
		const outcome = await settleIdentityChange({
			userId: USER,
			showKit: async (kit) => (kits.push(kit), true)
		});
		expect(outcome).toBe('finished');
		expect(await identitySeed(USER)).toEqual(next.seed);
		expect(kits).toEqual([
			{ kind: 'rotate', recoveryKey: '0ABC', earlier: true, storeFailure: null, revoked: [] }
		]);
		await expect(pendingChange(USER)).resolves.toBeNull();
	});

	it('waits while the server stands at its base', async () => {
		await pending('reset');
		const outcome = await settleIdentityChange({ userId: USER, showKit: confirm });
		expect(outcome).toBe('waiting');
		expect(await pendingChange(USER)).not.toBeNull();
		expect(await identitySeed(USER)).toEqual(old.seed);
	});

	it('is dropped once the server moved past its base to another key', async () => {
		await pending();
		server.key = b64(keyPair().public);
		server.seq = 4;
		const outcome = await settleIdentityChange({ userId: USER, showKit: confirm });
		expect(outcome).toBe('dropped');
		await expect(pendingChange(USER)).resolves.toBeNull();
		expect(await identitySeed(USER)).toEqual(old.seed);
	});

	it('is kept when the server cannot be asked', async () => {
		await pending();
		server.escrow = { status: 503 };
		await expect(settleIdentityChange({ userId: USER, showKit: confirm })).rejects.toMatchObject({
			kind: 'unreachable'
		});
		expect(await pendingChange(USER)).not.toBeNull();
	});

	it('is sent again by a new rotation, which never makes a second key', async () => {
		const io = {
			userId: USER,
			password: 'pw',
			module: async () => fakeModule(),
			showKit: confirm
		};
		server.rotate = { status: 503 };
		await expect(rotateIdentity('101', io)).rejects.toMatchObject({ kind: 'unknown' });
		const kept = await pendingChange(USER);
		server.rotate = (body: never) => server.land(body);
		await rotateIdentity('101', io);
		const keys = server
			.posts('/me/identity/rotate')
			.map((p) => (p.body as { new_identity: { identity_key: string } }).new_identity.identity_key);
		expect(keys).toEqual([kept!.identityKey, kept!.identityKey]);
		expect(await identitySeed(USER)).toEqual(kept!.seed);
	});

	it('stays when the kit is shown but the seed could not be stored', async () => {
		const kits: ChangeKit[] = [];
		// The disk fills while the request is out: the record was written, the replace fails.
		server.rotate = (body: never) => {
			idb.failWrites = new DOMException('full', 'QuotaExceededError');
			return server.land(body);
		};
		await rotateIdentity('101', {
			userId: USER,
			password: null,
			module: async () => fakeModule(),
			showKit: async (kit) => (kits.push(kit), true)
		});
		expect(kits).toHaveLength(1);
		expect(kits[0].storeFailure).toBe('quota');
		idb.failWrites = null;
		expect(await identitySeed(USER)).toEqual(old.seed);
		// The new seed lives on in the kept record, and the next settle stores it.
		const kept = await pendingChange(USER);
		expect(kept).not.toBeNull();
		await expect(settleIdentityChange({ userId: USER, showKit: confirm })).resolves.toBe(
			'finished'
		);
		expect(await identitySeed(USER)).toEqual(kept!.seed);
	});
});

describe('a record whose sealed part does not open', () => {
	async function spoil() {
		const name = 'change:' + USER + ':1';
		const record = idb.records().get(name) as { data: ArrayBuffer };
		idb.setRecord(name, { ...record, data: new Uint8Array(64).buffer });
	}

	it('is told, sent nowhere, and set aside, not deleted', async () => {
		const next = await pending();
		await spoil();
		await expect(settleIdentityChange({ userId: USER, showKit: confirm })).resolves.toBe(
			'unreadable'
		);
		await expect(
			rotateIdentity('101', {
				userId: USER,
				password: null,
				module: async () => fakeModule(),
				showKit: confirm
			})
		).rejects.toMatchObject({ kind: 'unreadable' });
		expect(server.posts('/me/identity/rotate')).toHaveLength(0);
		await setAsideIdentityChange(USER);
		await expect(identityChanges(USER)).resolves.toEqual([]);
		expect(idb.records().get('change-aside:' + USER + ':2')).toMatchObject({
			identityKey: b64(next.public)
		});
	});

	it('set aside a second time keeps the first set aside record', async () => {
		const first = await pending();
		await spoil();
		await setAsideIdentityChange(USER);
		const second = await pending();
		const name = 'change:' + USER + ':3';
		const record = idb.records().get(name) as { data: ArrayBuffer };
		idb.setRecord(name, { ...record, data: new Uint8Array(64).buffer });
		await setAsideIdentityChange(USER);
		expect(idb.records().get('change-aside:' + USER + ':2')).toMatchObject({
			identityKey: b64(first.public)
		});
		expect(idb.records().get('change-aside:' + USER + ':4')).toMatchObject({
			identityKey: b64(second.public)
		});
		await expect(identityChanges(USER)).resolves.toEqual([]);
	});

	it('is reported when the server holds its key, and never dropped then', async () => {
		const next = await pending();
		await spoil();
		server.key = b64(next.public);
		server.seq = 4;
		await expect(settleIdentityChange({ userId: USER, showKit: confirm })).resolves.toBe(
			'unreadable'
		);
		expect(await identityChanges(USER)).toHaveLength(1);
	});

	it('goes by its clear fields once the server moved past its base', async () => {
		await pending();
		await spoil();
		server.key = b64(keyPair().public);
		server.seq = 4;
		await expect(settleIdentityChange({ userId: USER, showKit: confirm })).resolves.toBe('dropped');
	});
});
