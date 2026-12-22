// A pending identity change ends only by what the server holds (DECISIONS Revision 46): (a) the
// server holds its key, so it landed and the seed is replaced; (b) the server moved past the
// base it was aimed at to another key, so it can never land and is dropped. No answer alone
// decides, no clock decides, and nothing is settled under another user's session.
import { pendingChange } from './pending-change.ts';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from './fake-indexeddb.ts';
import { fakeModule, keyPair, publicOf } from './fake-mls.ts';
import { FakeServer, refusal } from './fake-server.ts';
import { identitySeed, saveIdentitySeed } from './store.ts';
import { rotateIdentity } from './rotate.ts';
import { resetIdentity } from './reset.ts';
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

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const showKit = async (kit: ChangeKit) => (kits.push(kit), true);
const rotateIO = (password: string | null = 'pw') => ({
	userId: USER,
	password,
	module: async () => fakeModule(),
	showKit
});
const resetIO = (password: string | null = 'pw', recoveryCode: string | null = null) => ({
	userId: USER,
	password,
	recoveryCode,
	module: async () => fakeModule(),
	showKit
});
const failure = (p: Promise<unknown>) =>
	p.then(
		() => null,
		(e: unknown) => e as IdentityChangeError
	);
const stored = async () => b64(publicOf((await identitySeed(USER))!));

describe('a second copy of a request that already landed', () => {
	it('rotate: the 409 of the copy settles to the change that landed', async () => {
		server.rotate = (body: never) => {
			server.land(body);
			return refusal(409, 'conflict', { identity_seq: 4 });
		};
		await rotateIdentity('101', rotateIO());
		expect(server.seq).toBe(4);
		expect(await stored()).toBe(server.key);
		expect(kits).toMatchObject([{ kind: 'rotate', earlier: false, storeFailure: null }]);
		await expect(pendingChange(USER)).resolves.toBeNull();
	});

	it('reset: the 422 of the copy settles to the change that landed', async () => {
		server.reset = (body: never) => {
			server.landReset(body);
			return refusal(422, 'validation_failed');
		};
		await resetIdentity(resetIO());
		expect(await stored()).toBe(server.key);
		expect(kits).toMatchObject([{ kind: 'reset' }]);
		await expect(pendingChange(USER)).resolves.toBeNull();
	});

	it('a 2xx whose body cannot be read counts as unknown, never as refused', async () => {
		server.reset = (body: never) => {
			server.landReset(body);
			return { status: 200, body: undefined, headers: { 'Content-Length': '3' } };
		};
		const realFetch = globalThis.fetch;
		vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
			const r = await realFetch(url, init);
			return url.endsWith('/me/identity/reset') ? new Response('{{{', { status: 200 }) : r;
		});
		await resetIdentity(resetIO());
		expect(await stored()).toBe(server.key);
		expect(kits).toHaveLength(1);
	});
});

describe('while the server stands at the base', () => {
	it('a refusal keeps the record, and the next confirm sends that same record', async () => {
		server.reset = refusal(401, 'invalid_credentials');
		const e = await failure(resetIdentity(resetIO('wrong')));
		expect(e?.kind).toBe('wrong_password');
		const kept = await pendingChange(USER);
		expect(kept?.base).toEqual({ seq: 3, key: b64(old.public) });
		expect(await stored()).toBe(b64(old.public));
		server.reset = (body: never) => server.landReset(body);
		await resetIdentity(resetIO('right'));
		const [first, second] = server.posts('/me/identity/reset').map((p) => p.body as never);
		expect(second).toEqual({ ...(first as object), password: 'right' });
		expect(await stored()).toBe(kept!.identityKey);
		expect(kits).toHaveLength(1);
	});

	it('no clock ends it: a day later the record still waits', async () => {
		server.reset = new TypeError('network down');
		expect((await failure(resetIdentity(resetIO())))?.kind).toBe('unknown');
		vi.useFakeTimers({ toFake: ['Date'] });
		vi.setSystemTime(Date.now() + 86_400_000);
		await expect(settleIdentityChange({ userId: USER, showKit })).resolves.toBe('waiting');
		expect(await pendingChange(USER)).not.toBeNull();
	});

	it('once the server moved past the base to another key, the record goes', async () => {
		server.reset = new TypeError('network down');
		await failure(resetIdentity(resetIO()));
		server.key = b64(keyPair().public);
		server.seq = 4;
		await expect(settleIdentityChange({ userId: USER, showKit })).resolves.toBe('dropped');
		await expect(pendingChange(USER)).resolves.toBeNull();
		expect(await stored()).toBe(b64(old.public));
	});
});

describe('another user signed in', () => {
	it('a settle under another user leaves the record and the seed', async () => {
		server.reset = new TypeError('network down');
		await failure(resetIdentity(resetIO()));
		const kept = await pendingChange(USER);
		// The change landed, but the cookie is now another user's.
		server.key = kept!.identityKey;
		server.seq = 4;
		server.me = { status: 200, body: { user: { id: OTHER } } };
		const e = await failure(settleIdentityChange({ userId: USER, showKit }));
		expect(e?.kind).toBe('other_user');
		expect(await pendingChange(USER)).toEqual(kept);
		expect(await stored()).toBe(b64(old.public));
		expect(kits).toEqual([]);
	});

	it('a reset started as one user while the cookie is another changes neither identity nor seed', async () => {
		const other = keyPair();
		await saveIdentitySeed(OTHER, other.seed);
		// The server's session is the other user's; this tab read itself as USER, then the
		// cookie changed under it.
		server.user = OTHER;
		let reads = 0;
		server.me = () => ({ status: 200, body: { user: { id: reads++ < 2 ? USER : OTHER } } });
		const e = await failure(resetIdentity(resetIO()));
		expect(e?.kind).toBe('other_user');
		expect(server.key).toBe(b64(old.public));
		expect(server.seq).toBe(3);
		expect(await stored()).toBe(b64(old.public));
		expect(b64(publicOf((await identitySeed(OTHER))!))).toBe(b64(other.public));
		// The escrow read names the other user before anything is written.
		expect(await pendingChange(USER)).toBeNull();
	});

	it('nothing is sent when the signed-in user is another', async () => {
		server.me = { status: 200, body: { user: { id: OTHER } } };
		expect((await failure(resetIdentity(resetIO())))?.kind).toBe('other_user');
		expect(server.posts('/me/identity/reset')).toHaveLength(0);
	});
});

describe('without Web Locks', () => {
	it('two tabs resetting at once land one key, and both settle to it', async () => {
		vi.stubGlobal('navigator', {});
		const results = await Promise.allSettled([resetIdentity(resetIO()), resetIdentity(resetIO())]);
		expect(server.seq).toBe(4);
		expect(await stored()).toBe(server.key);
		await expect(pendingChange(USER)).resolves.toBeNull();
		// The tab that lost never makes a change of its own. It is told 'busy' when its record
		// was refused while the other tab's still waited, and 'changed' when the other tab's
		// change landed before it read the server again (changeIdentity, the read of `now`).
		// Which of the two it meets depends on how crypto.subtle and the fake database's timers
		// interleave the two tabs, so under load either is correct; the lines above hold for both.
		for (const r of results)
			if (r.status === 'rejected') expect(['busy', 'changed']).toContain(r.reason.kind);
		expect(results.filter((r) => r.status === 'fulfilled').length).toBeGreaterThanOrEqual(1);
		expect(server.posts('/me/identity/reset')).toHaveLength(1);
		expect(kits.length).toBeGreaterThanOrEqual(1);
		expect(new Set(kits.map((k) => k.recoveryKey)).size).toBe(1);
	});
});

describe('without Web Locks, the tab that lost while the other still waits', () => {
	it('is told busy, whatever the timers do', async () => {
		vi.stubGlobal('navigator', {});
		// The first reset request is held until the loser has answered, so the other tab's
		// record still waits when the loser's own record is refused.
		const inner = globalThis.fetch;
		let release!: () => void;
		const held = new Promise<void>((resolve) => (release = resolve));
		vi.stubGlobal('fetch', async (url: string, init?: RequestInit) =>
			url.endsWith('/me/identity/reset') ? (await held, inner(url, init)) : inner(url, init)
		);
		const tabs = [resetIdentity(resetIO()), resetIdentity(resetIO())];
		const loser = await Promise.race(tabs.map((t) => failure(t).then((e) => e ?? new Error('ok'))));
		expect(loser).toMatchObject({ kind: 'busy' });
		release();
		await Promise.allSettled(tabs);
		expect(server.posts('/me/identity/reset')).toHaveLength(1);
		expect(await stored()).toBe(server.key);
	});
});

describe('two tabs started together, with Web Locks', () => {
	it('the second settles on the first change and never makes a second one', async () => {
		let queue: Promise<unknown> = Promise.resolve();
		vi.stubGlobal('navigator', {
			locks: {
				request: (_name: string, work: () => Promise<unknown>) => {
					const run = queue.then(work);
					queue = run.catch(() => {});
					return run;
				}
			}
		});
		const results = await Promise.allSettled([
			rotateIdentity('101', rotateIO()),
			rotateIdentity('101', rotateIO())
		]);
		expect(server.posts('/me/identity/rotate')).toHaveLength(1);
		expect(server.seq).toBe(4);
		expect(await stored()).toBe(server.key);
		expect(results[0].status).toBe('fulfilled');
		expect(results[1]).toMatchObject({ status: 'rejected', reason: { kind: 'changed' } });
		expect(kits).toHaveLength(1);
	});
});

describe('the Web Lock and the kit', () => {
	it('is released before the kit is shown, and a kit left unconfirmed comes back', async () => {
		let held = 0;
		vi.stubGlobal('navigator', {
			locks: {
				request: async (_name: string, work: () => Promise<unknown>) => {
					held++;
					try {
						return await work();
					} finally {
						held--;
					}
				}
			}
		});
		const heldAtKit: number[] = [];
		await resetIdentity({
			...resetIO(),
			showKit: async (kit) => (heldAtKit.push(held), kits.push(kit), false)
		});
		expect(heldAtKit).toEqual([0]);
		// The page went with the kit open: the record stays, and the next visit shows it again.
		expect(await pendingChange(USER)).not.toBeNull();
		await expect(settleIdentityChange({ userId: USER, showKit })).resolves.toBe('finished');
		expect(kits.map((k) => k.earlier)).toEqual([false, true]);
		expect(kits[0].recoveryKey).toBe(kits[1].recoveryKey);
		await expect(pendingChange(USER)).resolves.toBeNull();
	});
});

describe('a rotation that signs out a device added while it ran', () => {
	it('names it after the change', async () => {
		server.devicesAfter = {
			status: 200,
			body: [
				{ id: '101', name: 'phone', signature_key: 'AA==', state: 'active' },
				{ id: '102', name: 'tablet', signature_key: 'AA==', state: 'revoked' }
			]
		};
		await rotateIdentity('101', rotateIO());
		expect(kits[0].revoked).toEqual(['tablet']);
	});
});

describe('the sentences', () => {
	it('a passkey reset that needs a code asks for one', async () => {
		server.reset = refusal(403, 'step_up_required');
		expect((await failure(resetIdentity(resetIO(null))))?.kind).toBe('code_needed');
	});

	it('a 403 to a reset that sent a code does not say the confirmation ran out', async () => {
		server.reset = refusal(403, 'step_up_required');
		const e = await failure(resetIdentity(resetIO('pw', 'ABCD-EFGH-JKMN')));
		expect(e?.kind).toBe('reconfirm');
		expect(e?.message).not.toMatch(/run out/);
	});

	it('a browser that holds its seed is never pointed at a reset', async () => {
		server.rotate = refusal(404, 'not_found');
		const notDevice = await failure(rotateIdentity('101', rotateIO()));
		expect(notDevice?.kind).toBe('not_device');
		expect(notDevice?.message).not.toMatch(/reset/i);
		server.key = b64(keyPair().public);
		const stale = await failure(rotateIdentity('101', rotateIO()));
		expect(stale?.kind).toBe('stale');
		expect(stale?.message).not.toMatch(/reset/i);
	});

	it('a browser without the seed may be pointed at a reset', async () => {
		vi.stubGlobal('indexedDB', new FakeIndexedDB());
		const e = await failure(rotateIdentity('101', rotateIO()));
		expect(e?.kind).toBe('no_seed');
		expect(e?.message).toMatch(/reset/i);
	});

	it('an account without an identity has its own sentence', async () => {
		server.escrow = refusal(404, 'not_found');
		const e = await failure(resetIdentity(resetIO()));
		expect(e?.kind).toBe('no_identity');
		expect(e?.message).not.toMatch(/reload/i);
	});
});
