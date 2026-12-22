// The player's code arrives in a chunk of its own. When that chunk does not come (offline, or a
// deploy replaced it), the slide keeps its poster and says the video could not be played, with
// Try again; the page itself never fails. After a deploy, Try again reloads the page once.
import { describe, expect, it, vi } from 'vitest';
import { againUrl, loadFailure, loadPlayer, markStore, reloadsFor, tryAgainStep } from './lazy.ts';

const URL_404 = 'http://127.0.0.1:4933/_app/immutable/chunks/media-OG57LPmd.js';
const timeout = () => new AbortController().signal;
const CSS = 'http://127.0.0.1:4933/_app/immutable/assets/VideoPlayer.later.BduYvzuP.css';
// The bundler preloads the player's style sheet first and imports nothing when that fails.
const style = new Error(`Unable to preload CSS for ${CSS}`);
const chromium = new TypeError(`Failed to fetch dynamically imported module: ${URL_404}`);

function storage() {
	const kept = new Map<string, string>();
	return {
		getItem: (k: string) => kept.get(k) ?? null,
		setItem: (k: string, v: string) => void kept.set(k, v)
	};
}

describe('loadPlayer', () => {
	it('gives the player when its code arrives', async () => {
		const Player = () => {};
		const got = await loadPlayer(async () => ({ default: Player }), {
			online: () => true,
			fetch: vi.fn(),
			timeout
		});
		expect(got).toEqual({ player: Player });
	});

	it('turns a rejected import into a failure of the slide, never a thrown error', async () => {
		const fetch = vi.fn(async () => new Response(null, { status: 404 }));
		const got = await loadPlayer(
			async () => {
				throw chromium;
			},
			{ online: () => true, fetch, timeout }
		);
		expect(got).toEqual({ failure: { kind: 'gone', url: URL_404 } });
		expect(fetch).toHaveBeenCalledWith(URL_404, {
			method: 'HEAD',
			cache: 'no-store',
			signal: expect.any(AbortSignal)
		});
	});
});

describe('loadFailure', () => {
	it('is offline when the browser says so, without asking the network', async () => {
		const fetch = vi.fn();
		expect(await loadFailure(chromium, { online: () => false, fetch, timeout })).toEqual({
			kind: 'offline',
			url: URL_404
		});
		expect(fetch).not.toHaveBeenCalled();
	});

	it('is offline when the check itself cannot reach the server', async () => {
		const fetch = vi.fn(async () => {
			throw new TypeError('Failed to fetch');
		});
		expect((await loadFailure(chromium, { online: () => true, fetch, timeout })).kind).toBe(
			'offline'
		);
	});

	it('cannot tell, and offers Try again as offline, when the check gets no answer in time', async () => {
		// A check that never answers until its time limit ends it.
		const fetch = vi.fn(
			(_url: string, init: RequestInit) =>
				new Promise<Response>((_answer, fail) =>
					init.signal?.addEventListener('abort', () => fail(init.signal?.reason))
				)
		);
		const limit = new AbortController();
		const got = loadFailure(chromium, { online: () => true, fetch, timeout: () => limit.signal });
		limit.abort(new DOMException('timed out', 'TimeoutError'));
		expect(await got).toEqual({ kind: 'offline', url: URL_404 });
	});

	it('is a failure of another kind for any other answer, or with no address in the error', async () => {
		const fetch = vi.fn(async () => new Response('', { status: 200 }));
		expect((await loadFailure(chromium, { online: () => true, fetch, timeout })).kind).toBe(
			'failed'
		);
		const safari = new TypeError('Importing a module script failed.');
		expect(await loadFailure(safari, { online: () => true, fetch, timeout })).toEqual({
			kind: 'failed',
			url: null
		});
	});
});

describe('loadFailure of the player import when its style sheet failed', () => {
	it('is the same retryable failure, the code not yet asked for, checked by the file named', async () => {
		const fetch = vi.fn(async () => new Response('', { status: 200 }));
		expect(await loadFailure(style, { online: () => true, fetch, timeout })).toEqual({
			kind: 'failed',
			url: null,
			fresh: true
		});
		expect(fetch).toHaveBeenCalledWith(CSS, expect.objectContaining({ method: 'HEAD' }));
		expect(await loadFailure(style, { online: () => false, fetch, timeout })).toEqual({
			kind: 'offline',
			url: null,
			fresh: true
		});
	});
});

describe('againUrl', () => {
	it('asks for the same file under a new address, since the browser keeps a failed import', () => {
		expect(againUrl({ kind: 'offline', url: URL_404 }, 1)).toBe(`${URL_404}?again=1`);
		expect(againUrl({ kind: 'failed', url: URL_404 }, 2)).toBe(`${URL_404}?again=2`);
	});

	it('imports the usual way when the error named no file', () => {
		expect(againUrl({ kind: 'failed', url: null }, 1)).toBeNull();
	});
});

describe('reloadsFor', () => {
	it('reloads once for code a deploy replaced, then imports again instead', () => {
		const s = storage();
		const gone = { kind: 'gone', url: URL_404 } as const;
		expect(reloadsFor(gone, s)).toBe(true);
		// The page after that reload still cannot find the same file: no second reload.
		expect(reloadsFor(gone, s)).toBe(false);
	});

	it('never reloads for an offline or other failure', () => {
		const s = storage();
		expect(reloadsFor({ kind: 'offline', url: URL_404 }, s)).toBe(false);
		expect(reloadsFor({ kind: 'failed', url: URL_404 }, s)).toBe(false);
	});

	it('reloads on every press when the session storage cannot keep the mark', () => {
		const gone = { kind: 'gone', url: URL_404 } as const;
		expect(reloadsFor(gone, null)).toBe(true);
		expect(reloadsFor(gone, null)).toBe(true);
		// Read works, write throws: the store is unusable too, so a deploy still reloads.
		const writeless = {
			getItem: () => null,
			setItem: () => {
				throw new DOMException('quota', 'QuotaExceededError');
			}
		};
		expect(reloadsFor(gone, writeless)).toBe(true);
		expect(reloadsFor(gone, writeless)).toBe(true);
	});
});

describe('tryAgainStep', () => {
	const safari = { kind: 'failed', url: null } as const;

	it('reloads the page when the error named no file and the browser is online', () => {
		const s = storage();
		expect(tryAgainStep(safari, 1, s, true)).toEqual({ reload: true });
		expect(tryAgainStep(safari, 2, s, true)).toEqual({ reload: true });
	});

	it('never reloads offline when the error named no file: the import is asked for again', () => {
		const s = storage();
		const offline = { kind: 'offline', url: null } as const;
		expect(tryAgainStep(offline, 1, s, false)).toEqual({ retry: true });
		expect(tryAgainStep(safari, 1, s, false)).toEqual({ retry: true });
	});

	it('imports under a new address when the error named the file, reloading once when it is gone', () => {
		const s = storage();
		expect(tryAgainStep({ kind: 'failed', url: URL_404 }, 1, s, true)).toEqual({
			load: `${URL_404}?again=1`
		});
		const gone = { kind: 'gone', url: URL_404 } as const;
		expect(tryAgainStep(gone, 1, s, true)).toEqual({ reload: true });
		// After that reload the attempts count afresh, and the mark is there.
		expect(tryAgainStep(gone, 1, s, true)).toEqual({ load: `${URL_404}?again=1` });
		expect(tryAgainStep(gone, 1, null, true)).toEqual({ reload: true });
	});

	it('imports again in place when the style sheet failed, online or not, however often', () => {
		for (const online of [true, false])
			for (const attempt of [1, 2, 3])
				expect(
					tryAgainStep({ kind: 'failed', url: null, fresh: true }, attempt, storage(), online)
				).toEqual({ retry: true });
		expect(tryAgainStep({ kind: 'gone', url: null, fresh: true }, 1, null, true)).toEqual({
			reload: true
		});
	});

	it('reloads online on a press after a press whose import failed again; never offline', () => {
		const failed = { kind: 'failed', url: URL_404 } as const;
		expect(tryAgainStep(failed, 2, storage(), true)).toEqual({ reload: true });
		expect(tryAgainStep(failed, 2, storage(), false)).toEqual({ load: `${URL_404}?again=2` });
		const offline = { kind: 'offline', url: null } as const;
		expect(tryAgainStep(offline, 2, storage(), false)).toEqual({ retry: true });
	});
});

describe('markStore', () => {
	const fails = () => {
		throw new DOMException('denied', 'SecurityError');
	};

	it('is the session storage when it can be read and written', () => {
		const s = storage();
		expect(markStore(() => s)).toBe(s);
	});

	it('is none when the storage throws on access, on read or on write', () => {
		expect(markStore(fails)).toBeNull();
		expect(markStore(() => ({ getItem: fails, setItem: () => undefined }))).toBeNull();
		expect(markStore(() => ({ getItem: () => null, setItem: fails }))).toBeNull();
	});

	it('keeps a mark already there', () => {
		const s = storage();
		s.setItem('player-reloaded', URL_404);
		markStore(() => s);
		expect(reloadsFor({ kind: 'gone', url: URL_404 }, s)).toBe(false);
	});
});
