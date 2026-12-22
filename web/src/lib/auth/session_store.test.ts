import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '#lib/api/client.ts';
import type { Me } from '#lib/api/types.ts';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { identitySeed, saveIdentitySeed } from '#lib/identity/store.ts';
import {
	checkSession,
	ended,
	endBoot,
	me,
	refreshMe,
	setMe,
	signOut,
	startSession,
	unconfirmed,
	updateMe,
	watchSignedInMark,
	watchUnauthorized,
	watchVisibility
} from './session.svelte.ts';
import { beginStart, endStart, homePath, takeStart } from '#lib/start_data.ts';

const user: Me = {
	user: { id: '9', username: 'ada', display_name: 'Ada', avatar: null, is_private: false },
	role: 'moderator',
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
	security_events_since_last_seen: 2
};

function json(status: number, body: unknown): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json' }
	});
}

type Call = { url: string; method: string; body: unknown };

function stubFetch(answer: (call: Call) => Response | Promise<Response>): Call[] {
	const calls: Call[] = [];
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		const call = {
			url,
			method: init.method ?? 'GET',
			body: init.body === undefined ? undefined : JSON.parse(String(init.body))
		};
		calls.push(call);
		return answer(call);
	});
	return calls;
}

beforeEach(() => {
	setMe(null);
	vi.stubGlobal('indexedDB', new FakeIndexedDB());
});

afterEach(() => {
	vi.unstubAllGlobals();
});

describe('session store', () => {
	it('starts signed out', () => {
		expect(me.value).toBeNull();
	});

	it('reads GET /me into me.value', async () => {
		const calls = stubFetch(() => json(200, user));
		await expect(refreshMe()).resolves.toEqual(user);
		expect(me.value).toEqual(user);
		expect(calls).toEqual([{ url: '/api/v1/me', method: 'GET', body: undefined }]);
	});

	it('is signed out after a 401', async () => {
		setMe(user);
		stubFetch(() => json(401, { error: { code: 'unauthenticated', message: 'sign in first' } }));
		await expect(refreshMe()).resolves.toBeNull();
		expect(me.value).toBeNull();
	});

	it('keeps the user and rethrows when the server is down', async () => {
		setMe(user);
		stubFetch(() => json(503, { error: { code: 'unavailable', message: 'busy' } }));
		await expect(refreshMe()).rejects.toMatchObject({ code: 'unavailable' });
		expect(me.value).toEqual(user);
	});

	it('lets a sign in that lands during a refresh win', async () => {
		let release: (r: Response) => void = () => {};
		stubFetch(() => new Promise<Response>((r) => (release = r)));
		const pending = refreshMe();
		setMe(user);
		release(json(401, { error: { code: 'unauthenticated', message: 'sign in first' } }));
		await pending;
		expect(me.value).toEqual(user);
	});

	it('shares one GET /me among refreshes made while it runs', async () => {
		let release: (r: Response) => void = () => {};
		const calls = stubFetch(() => new Promise<Response>((r) => (release = r)));
		const a = refreshMe();
		const b = refreshMe();
		const c = refreshMe();
		expect(calls).toHaveLength(1);
		release(json(200, user));
		await Promise.all([a, b, c]);
		expect(await b).toEqual(user);
		// Once it is answered, the next refresh asks again.
		const again = stubFetch(() => json(200, user));
		await refreshMe();
		expect(again).toHaveLength(1);
	});

	it('starts a new GET /me for a refresh made after a sign in or out', async () => {
		const calls = stubFetch(() => new Promise<Response>(() => {}));
		void refreshMe();
		setMe(user);
		void refreshMe();
		expect(calls).toHaveLength(2);
	});

	it('changes the user through PATCH /me', async () => {
		setMe(user);
		const changed = { ...user, bio: 'hello' };
		const calls = stubFetch(() => json(200, changed));
		await expect(updateMe({ bio: 'hello' })).resolves.toEqual(changed);
		expect(me.value).toEqual(changed);
		expect(calls).toEqual([{ url: '/api/v1/me', method: 'PATCH', body: { bio: 'hello' } }]);
	});

	it('signs out with POST /auth/logout and an empty object, and clears the user', async () => {
		setMe(user);
		const calls = stubFetch(() => new Response(null, { status: 204 }));
		await signOut();
		expect(calls).toEqual([{ url: '/api/v1/auth/logout', method: 'POST', body: {} }]);
		expect(me.value).toBeNull();
	});

	it('counts a sign out of an already ended session as signed out', async () => {
		setMe(user);
		stubFetch(() => json(401, { error: { code: 'unauthenticated', message: 'sign in first' } }));
		await signOut();
		expect(me.value).toBeNull();
	});

	it('keeps the identity seed of this browser across a sign out (DESIGN 4.10.2)', async () => {
		const seed = crypto.getRandomValues(new Uint8Array(32));
		await expect(saveIdentitySeed('9', seed)).resolves.toBeUndefined();
		setMe(user);
		stubFetch(() => new Response(null, { status: 204 }));
		await signOut();
		await expect(identitySeed('9')).resolves.toEqual(seed);
	});
});

describe('the session the app starts with', () => {
	it('is read by one GET /me, which the first check of the signed in pages reuses', async () => {
		const calls = stubFetch(() => json(200, user));
		await startSession();
		// The signed in pages mount once their modules have arrived, after the answer.
		await expect(checkSession()).resolves.toEqual(user);
		expect(calls).toHaveLength(1);
	});

	it('shares a start answer still on its way', async () => {
		let release: (r: Response) => void = () => {};
		const calls = stubFetch(() => new Promise<Response>((r) => (release = r)));
		const start = startSession();
		const check = checkSession();
		release(json(200, user));
		await Promise.all([start, check]);
		expect(calls).toHaveLength(1);
	});

	it('is reused once: a later check, a try again, asks again', async () => {
		const calls = stubFetch(() => json(200, user));
		await startSession();
		await checkSession();
		await checkSession();
		expect(calls).toHaveLength(2);
	});

	it('is not reused after a sign in or out', async () => {
		const calls = stubFetch(() => json(401, { error: { code: 'unauthenticated', message: 'x' } }));
		await startSession();
		setMe(user);
		stubFetch(() => json(200, user));
		await expect(checkSession()).resolves.toEqual(user);
		expect(calls).toHaveLength(1);
	});

	it('is not reused when it failed, so Try again reaches the server', async () => {
		stubFetch(() => json(503, { error: { code: 'unavailable', message: 'busy' } }));
		await expect(startSession()).rejects.toMatchObject({ code: 'unavailable' });
		const calls = stubFetch(() => json(200, user));
		await expect(checkSession()).resolves.toEqual(user);
		expect(calls).toHaveLength(1);
	});
});

describe('the first data asked for beside the start GET /me', () => {
	const started = () => {
		endStart();
		beginStart('/', () => Promise.resolve({ items: [] }));
	};

	it('is dropped when the start answer failed, so the screen asks the server again', async () => {
		stubFetch(() => json(503, { error: { code: 'unavailable', message: 'busy' } }));
		started();
		await expect(startSession()).rejects.toMatchObject({ code: 'unavailable' });
		stubFetch(() => json(200, user));
		await checkSession();
		expect(takeStart(homePath(null))).toBeNull();
	});

	it('is dropped when the reused start answer fails', async () => {
		let release: (r: Response) => void = () => {};
		stubFetch(() => new Promise<Response>((r) => (release = r)));
		started();
		const start = startSession();
		const check = checkSession();
		release(json(500, { error: { code: 'internal', message: 'x' } }));
		await expect(check).rejects.toMatchObject({ code: 'internal' });
		await start.catch(() => {});
		expect(takeStart(homePath(null))).toBeNull();
	});

	it('is dropped when the first check does not reuse the start answer', async () => {
		const calls = stubFetch(() => json(200, user));
		started();
		await startSession();
		// The same account written again (a profile edit, say) before the signed in pages checked.
		setMe(user);
		await checkSession();
		expect(calls).toHaveLength(2);
		expect(takeStart(homePath(null))).toBeNull();
	});

	it('serves only the first screen: after the first navigation both are asked for again', async () => {
		const calls = stubFetch(() => json(200, user));
		started();
		await startSession();
		endBoot();
		expect(takeStart(homePath(null))).toBeNull();
		await checkSession();
		expect(calls).toHaveLength(2);
	});

	it('belongs to the account the start answer names: another account drops it', async () => {
		stubFetch(() => json(200, user));
		started();
		await startSession();
		const other = { ...user, user: { ...user.user, id: '10', username: 'bob' } };
		stubFetch(() => json(200, other));
		await refreshMe();
		expect(takeStart(homePath(null))).toBeNull();
	});

	it('is dropped by a sign in or out, and kept when the same account is updated', async () => {
		stubFetch(() => json(200, user));
		started();
		await startSession();
		setMe({ ...user, bio: 'new' });
		expect(takeStart(homePath(null))).not.toBeNull();
		started();
		await refreshMe();
		setMe(null);
		expect(takeStart(homePath(null))).toBeNull();
	});

	it('is dropped when the session ended (401) or GET /me failed later', async () => {
		stubFetch(() => json(200, user));
		started();
		await startSession();
		stubFetch(() => json(401, { error: { code: 'unauthenticated', message: 'x' } }));
		await refreshMe();
		expect(takeStart(homePath(null))).toBeNull();
		stubFetch(() => json(200, user));
		started();
		await refreshMe();
		stubFetch(() => json(500, { error: { code: 'internal', message: 'x' } }));
		await refreshMe().catch(() => {});
		expect(takeStart(homePath(null))).toBeNull();
	});

	it('is not handed out before a GET /me named its account', () => {
		started();
		expect(takeStart(homePath(null))).toBeNull();
	});

	it('stays for the screen when the start answer is reused and succeeds', async () => {
		stubFetch(() => json(200, user));
		started();
		await startSession();
		await checkSession();
		expect(takeStart(homePath(null))).not.toBeNull();
	});
});

describe('the mark of a signed in browser', () => {
	function storage() {
		const items = new Map<string, string>();
		vi.stubGlobal('localStorage', {
			getItem: (k: string) => items.get(k) ?? null,
			setItem: (k: string, v: string) => void items.set(k, v),
			removeItem: (k: string) => void items.delete(k)
		});
		return items;
	}

	it('is set by a GET /me that names an account and a sign in, and holds no identity', async () => {
		const items = storage();
		stubFetch(() => json(200, user));
		await refreshMe();
		expect([...items.values()]).toEqual(['1']);
		setMe(null);
		setMe(user);
		expect([...items.values()]).toEqual(['1']);
	});

	it('is cleared by a sign out and by a 401 from GET /me', async () => {
		const items = storage();
		setMe(user);
		stubFetch(() => new Response(null, { status: 204 }));
		await signOut();
		expect(items.size).toBe(0);
		setMe(user);
		stubFetch(() => json(401, { error: { code: 'unauthenticated', message: 'x' } }));
		await refreshMe();
		expect(items.size).toBe(0);
	});

	it('is not flipped by a GET /me that a sign in or out overtook', async () => {
		const items = storage();
		let answer: (r: Response) => void = () => {};
		stubFetch(() => new Promise<Response>((r) => (answer = r)));
		// Asked while signed in, answered after the sign out: it named the old account.
		setMe(user);
		const late = refreshMe();
		setMe(null);
		answer(json(200, user));
		await late;
		expect(items.size).toBe(0);
		// Asked while signed out, answered 401 after a sign in.
		const early = refreshMe();
		setMe(user);
		answer(json(401, { error: { code: 'unauthenticated', message: 'x' } }));
		await early;
		expect([...items.values()]).toEqual(['1']);
	});

	it('is not set again by a GET /me answered after another tab signed out', async () => {
		const items = storage();
		setMe(user);
		const answers: ((r: Response) => void)[] = [];
		stubFetch(() => new Promise<Response>((r) => answers.push(r)));
		const listeners: ((e: { key: string | null }) => void)[] = [];
		const stop = watchSignedInMark({
			addEventListener: (_t, fn) => listeners.push(fn),
			removeEventListener: () => {}
		});
		// Asked while signed in, here; another tab signs out before the answer arrives.
		const late = refreshMe();
		items.clear();
		for (const fn of listeners) fn({ key: 'signed-in' });
		answers[0](json(200, user));
		await late.catch(() => {});
		// The tab asked again after the change; that answer is the one that counts.
		expect(answers).toHaveLength(2);
		answers[1](json(401, { error: { code: 'unauthenticated', message: 'x' } }));
		await refreshMe();
		expect(items.size).toBe(0);
		expect(me.value).toBeNull();
		stop();
	});

	it('keeps a signed in shell without an identity when GET /me cannot reach the server', async () => {
		const items = storage();
		items.set('signed-in', '1');
		vi.stubGlobal('fetch', async () => {
			throw new TypeError('Failed to fetch');
		});
		await refreshMe().catch(() => {});
		expect(me.value).toBeNull();
		expect(unconfirmed.value).toBe(true);
		// An answer from the server settles it either way.
		stubFetch(() => json(401, { error: { code: 'unauthenticated', message: 'x' } }));
		await refreshMe();
		expect(unconfirmed.value).toBe(false);
	});

	it('keeps no signed in shell for a browser without the mark, or after a server error', async () => {
		const items = storage();
		vi.stubGlobal('fetch', async () => {
			throw new TypeError('Failed to fetch');
		});
		await refreshMe().catch(() => {});
		expect(unconfirmed.value).toBe(false);
		items.set('signed-in', '1');
		stubFetch(() => json(500, { error: { code: 'internal', message: 'x' } }));
		await refreshMe().catch(() => {});
		expect(unconfirmed.value).toBe(false);
	});

	it('keeps a known account as it is when a later GET /me cannot reach the server', async () => {
		const items = storage();
		items.set('signed-in', '1');
		setMe(user);
		vi.stubGlobal('fetch', async () => {
			throw new TypeError('Failed to fetch');
		});
		await refreshMe().catch(() => {});
		expect(me.value?.user.username).toBe('ada');
		expect(unconfirmed.value).toBe(false);
	});

	it('ends the unconfirmed shell once GET /me names the account', async () => {
		const items = storage();
		items.set('signed-in', '1');
		vi.stubGlobal('fetch', async () => {
			throw new TypeError('Failed to fetch');
		});
		await refreshMe().catch(() => {});
		stubFetch(() => json(200, user));
		await refreshMe();
		expect(unconfirmed.value).toBe(false);
		expect(me.value?.user.username).toBe('ada');
	});

	it('stays after a GET /me that failed otherwise', async () => {
		const items = storage();
		setMe(user);
		stubFetch(() => json(500, { error: { code: 'internal', message: 'x' } }));
		await refreshMe().catch(() => {});
		expect(items.size).toBe(1);
	});
});

describe('session refresh when the tab comes back', () => {
	function fakeDocument() {
		const listeners: (() => void)[] = [];
		return {
			visibilityState: 'hidden' as DocumentVisibilityState,
			addEventListener: (_type: 'visibilitychange', fn: () => void) => void listeners.push(fn),
			removeEventListener: (_type: 'visibilitychange', fn: () => void) =>
				void listeners.splice(listeners.indexOf(fn), 1),
			fire() {
				for (const fn of [...listeners]) fn();
			}
		};
	}

	it('reads GET /me when the tab becomes visible, at most once every 5 seconds', async () => {
		const calls = stubFetch(() => json(401, { error: { code: 'unauthenticated', message: 'x' } }));
		const doc = fakeDocument();
		let clock = 1_000_000;
		const stop = watchVisibility(doc, () => clock);
		doc.visibilityState = 'visible';
		doc.fire();
		// Let that GET /me finish: a refresh asked for while one runs shares it.
		await new Promise((r) => setTimeout(r, 0));
		expect(calls).toHaveLength(1);
		clock += 3_000;
		doc.fire();
		expect(calls).toHaveLength(1);
		doc.visibilityState = 'hidden';
		clock += 2_500;
		doc.fire();
		expect(calls).toHaveLength(1);
		doc.visibilityState = 'visible';
		doc.fire();
		expect(calls).toHaveLength(2);
		stop();
		clock += 120_000;
		doc.fire();
		expect(calls).toHaveLength(2);
	});

	it('notices a sign out made in another tab', async () => {
		setMe(user);
		stubFetch(() => json(401, { error: { code: 'unauthenticated', message: 'x' } }));
		const doc = fakeDocument();
		watchVisibility(doc, () => 5_000_000);
		doc.visibilityState = 'visible';
		doc.fire();
		await new Promise((r) => setTimeout(r, 0));
		expect(me.value).toBeNull();
	});
});

describe('a signed in tab that learns the session ended', () => {
	const gone = () => json(401, { error: { code: 'unauthenticated', message: 'x' } });

	function fakeWindow() {
		const listeners: (() => void)[] = [];
		return {
			addEventListener: (_type: 'focus', fn: () => void) => void listeners.push(fn),
			removeEventListener: (_type: 'focus', fn: () => void) =>
				void listeners.splice(listeners.indexOf(fn), 1),
			fire() {
				for (const fn of [...listeners]) fn();
			}
		};
	}

	it('checks the session once when the window gains focus, and not again within 5 seconds', async () => {
		setMe(user);
		const calls = stubFetch(gone);
		const doc = {
			visibilityState: 'visible' as DocumentVisibilityState,
			addEventListener() {},
			removeEventListener() {}
		};
		const win = fakeWindow();
		let clock = 9_000_000;
		const stop = watchVisibility(doc, () => clock, win);
		win.fire();
		await new Promise((r) => setTimeout(r, 0));
		expect(calls.map((c) => c.url)).toEqual(['/api/v1/me']);
		expect(me.value).toBeNull();
		win.fire();
		expect(calls).toHaveLength(1);
		clock += 6_000;
		setMe(user);
		win.fire();
		expect(calls).toHaveLength(2);
		stop();
		clock += 60_000;
		win.fire();
		expect(calls).toHaveLength(2);
	});

	it('checks the session when any call of a signed in tab answers 401 unauthenticated', async () => {
		setMe(user);
		const calls = stubFetch(gone);
		const stop = watchUnauthorized();
		await expect(api('GET', '/feed/home')).rejects.toMatchObject({ status: 401 });
		await new Promise((r) => setTimeout(r, 0));
		expect(calls.map((c) => c.url)).toEqual(['/api/v1/feed/home', '/api/v1/me']);
		expect(me.value).toBeNull();
		stop();
	});

	it('does not ask again for a wrong password, a signed out tab or after it stopped', async () => {
		const wrong = () => json(401, { error: { code: 'invalid_credentials', message: 'x' } });
		setMe(user);
		let calls = stubFetch(wrong);
		const stop = watchUnauthorized();
		await expect(api('POST', '/me/step-up/password', {})).rejects.toBeDefined();
		await new Promise((r) => setTimeout(r, 0));
		expect(calls).toHaveLength(1);
		setMe(null);
		calls = stubFetch(gone);
		await expect(api('GET', '/feed/home')).rejects.toBeDefined();
		await new Promise((r) => setTimeout(r, 0));
		expect(calls).toHaveLength(1);
		stop();
		setMe(user);
		calls = stubFetch(gone);
		await expect(api('GET', '/feed/home')).rejects.toBeDefined();
		await new Promise((r) => setTimeout(r, 0));
		expect(calls).toHaveLength(1);
	});

	it('marks the session as ended after a 401 of a signed in tab, and only then', async () => {
		setMe(user);
		stubFetch(gone);
		const stop = watchUnauthorized();
		expect(ended.value).toBe(false);
		await expect(api('GET', '/feed/home')).rejects.toMatchObject({ status: 401 });
		await new Promise((r) => setTimeout(r, 0));
		expect(me.value).toBeNull();
		expect(ended.value).toBe(true);
		// Signing in again clears it.
		setMe(user);
		expect(ended.value).toBe(false);
		stop();
	});

	it('does not mark a sign out, a plain visit or a 401 that GET /me does not confirm', async () => {
		setMe(user);
		stubFetch((call) =>
			call.url.endsWith('/auth/logout') ? new Response(null, { status: 204 }) : gone()
		);
		await signOut();
		expect(me.value).toBeNull();
		expect(ended.value).toBe(false);
		// A signed out visit: GET /me answers 401 and nothing was ended.
		stubFetch(gone);
		await refreshMe();
		expect(ended.value).toBe(false);
		// A 401 of a call while GET /me still shows the account.
		setMe(user);
		stubFetch((call) => (call.url.endsWith('/me') ? json(200, user) : gone()));
		const stop = watchUnauthorized();
		await expect(api('GET', '/feed/home')).rejects.toMatchObject({ status: 401 });
		await new Promise((r) => setTimeout(r, 0));
		expect(me.value).toEqual(user);
		expect(ended.value).toBe(false);
		stop();
	});
});
