// Without Web Locks two tabs of one browser run their changes side by side (DECISIONS Revision
// 46). Two rules hold then on their own: a seed is replaced only by a record whose
// key the server holds at a read made just before, and a change starts only when no other
// record of the user waits, checked and written in one IndexedDB transaction.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from './fake-indexeddb.ts';
import { fakeModule, keyPair, publicOf } from './fake-mls.ts';
import { FakeServer } from './fake-server.ts';
import { identityChanges } from './change-store.ts';
import { identitySeed, saveIdentitySeed } from './store.ts';
import { resetIdentity } from './reset.ts';
import { rotateIdentity } from './rotate.ts';
import { IdentityChangeError, type ChangeKit, type ChangeModule } from './change.ts';

const USER = '7310000000000001';
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');

let server: FakeServer;
let kits: ChangeKit[];

beforeEach(async () => {
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
	vi.stubGlobal('navigator', {});
	const old = keyPair();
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
const io = (module: () => Promise<ChangeModule> = async () => fakeModule()) => ({
	userId: USER,
	password: 'pw',
	recoveryCode: null,
	module,
	showKit
});
const failure = (p: Promise<unknown>) =>
	p.then(
		() => null,
		(e: unknown) => e as IdentityChangeError
	);
const stored = async () => b64(publicOf((await identitySeed(USER))!));
const gate = () => {
	let open!: () => void;
	const opened = new Promise<void>((resolve) => (open = resolve));
	return { open, opened };
};

describe('two tabs without Web Locks', () => {
	it('a tab held after its answer never writes its seed over the change that landed since', async () => {
		// Tab 2 starts first and is held while it makes its change, after it found nothing to settle.
		const tab2Module = gate();
		const tab2 = failure(
			resetIdentity(
				io(async () => {
					await tab2Module.opened;
					return fakeModule();
				})
			)
		);
		await vi.waitFor(() => expect(server.requests.length).toBeGreaterThanOrEqual(3));
		// Tab 1 lands its reset and is held at the first request after the answer.
		const tab1Resume = gate();
		const landReset = server.reset;
		server.reset = (body: never) => {
			const answer = landReset instanceof Function ? landReset(body) : landReset;
			const me = server.me;
			server.me = async () => {
				server.me = me;
				await tab1Resume.opened;
				return { status: 200, body: { user: { id: USER } } };
			};
			return answer as never;
		};
		const tab1 = failure(resetIdentity(io()));
		await vi.waitFor(() => expect(server.seq).toBe(4));
		server.reset = landReset;
		// Tab 2 goes on from the new seq, then tab 1 resumes.
		tab2Module.open();
		await tab2;
		tab1Resume.open();
		// Tab 2 showed the kit of tab 1's change and the user confirmed it there.
		expect((await tab1)?.kind).toBe('elsewhere');
		expect(await stored()).toBe(server.key);
		expect(server.posts('/me/identity/reset')).toHaveLength(1);
		expect(new Set(kits.map((k) => k.recoveryKey)).size).toBe(1);
	});

	it('two resets started together send one request and show one kit', async () => {
		const results = await Promise.all([failure(resetIdentity(io())), failure(resetIdentity(io()))]);
		expect(server.posts('/me/identity/reset')).toHaveLength(1);
		expect(server.seq).toBe(4);
		expect(await stored()).toBe(server.key);
		expect(new Set(kits.map((k) => k.recoveryKey)).size).toBe(1);
		// The tab that lost is refused one of two ways, whichever step it reaches first: its record
		// write meets the winner's record ('busy'), or the winner's change already landed when it
		// re-reads the identity ('changed'). Both end it without a request or a second kit.
		for (const e of results) if (e) expect(['busy', 'changed']).toContain(e.kind);
	});

	it('two rotations started together send one request and show one kit', async () => {
		await Promise.all([failure(rotateIdentity('101', io())), failure(rotateIdentity('101', io()))]);
		expect(server.posts('/me/identity/rotate')).toHaveLength(1);
		expect(server.seq).toBe(4);
		expect(await stored()).toBe(server.key);
		expect(new Set(kits.map((k) => k.recoveryKey)).size).toBe(1);
	});
});

describe('the seed replace', () => {
	it('never takes the seed of a change whose key the server does not hold', async () => {
		const before = await stored();
		// A 2xx that did not land: the server still holds the old key.
		server.reset = { status: 204 };
		await failure(resetIdentity(io()));
		expect(await stored()).toBe(before);
		expect(server.key).toBe(before);
		expect(kits).toEqual([]);
		expect(await identityChanges(USER)).toHaveLength(1);
	});
});
