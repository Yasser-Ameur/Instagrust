import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	PAGE_NOT_OFFLINE,
	SERVER_UNREACHABLE,
	errorHeading,
	offlinePageError,
	reloadsAfterDeploy
} from './offline_page.ts';

// What kit hands the hook for an error thrown by code: kind unknown.
const unknown = (error: unknown) => ({ kind: 'unknown' as const, error });

describe('a page whose code was never fetched, opened offline', () => {
	const file = 'http://127.0.0.1/_app/immutable/nodes/8.later.abc.js';
	const chromium = new TypeError(`Failed to fetch dynamically imported module: ${file}`);
	const log = () => undefined;
	const timeout = () => new AbortController().signal;
	const unreachable = {
		online: () => true,
		fetch: () => Promise.reject(new TypeError('down')),
		timeout,
		log,
		target: '/reels'
	};
	const answering = {
		online: () => true,
		fetch: () => Promise.resolve(new Response('')),
		timeout,
		log,
		target: '/reels'
	};
	const offline = { ...answering, online: () => false };

	it('says the server could not be reached when the browser is online but the file cannot be fetched', async () => {
		const reached = { message: SERVER_UNREACHABLE };
		expect(await offlinePageError(unknown(chromium), unreachable)).toEqual(reached);
		const firefox = new TypeError(`error loading dynamically imported module: ${file}`);
		expect(await offlinePageError(unknown(firefox), unreachable)).toEqual(reached);
	});

	it('says the page is not available offline yet when the browser is offline', async () => {
		expect(await offlinePageError(unknown(chromium), offline)).toEqual({
			message: PAGE_NOT_OFFLINE
		});
	});

	it('gives up on a check that gets no answer within its time limit', async () => {
		const hanging = {
			...answering,
			timeout: () => AbortSignal.abort(),
			fetch: (_: string, init: RequestInit) =>
				new Promise<Response>((_, fail) => {
					if (init.signal?.aborted) fail(new DOMException('timed out', 'TimeoutError'));
				})
		};
		expect(await offlinePageError(unknown(chromium), hanging)).toEqual({
			message: SERVER_UNREACHABLE
		});
	});

	it('says so too when the page style sheet, preloaded first, could not be fetched', async () => {
		const css = new Error(
			'Unable to preload CSS for http://127.0.0.1/_app/immutable/assets/8.later.abc.css'
		);
		expect(await offlinePageError(unknown(css), unreachable)).toEqual({
			message: SERVER_UNREACHABLE
		});
		expect(await offlinePageError(unknown(css), answering)).toBeUndefined();
	});

	it('trusts the browser saying it is offline, as Safari names no file', async () => {
		const safari = new TypeError('Importing a module script failed.');
		expect(await offlinePageError(unknown(safari), offline)).toEqual({ message: PAGE_NOT_OFFLINE });
		expect(await offlinePageError(unknown(safari), answering)).toBeUndefined();
	});

	it('leaves a failed import alone when its file answers, and any other error', async () => {
		expect(await offlinePageError(unknown(chromium), answering)).toBeUndefined();
		expect(
			await offlinePageError(unknown(new TypeError('x is not a function')), offline)
		).toBeUndefined();
		expect(await offlinePageError(unknown(String(chromium.message)), offline)).toBeUndefined();
	});

	it('logs every error it leaves to the error page, as the framework does, and none it explains', async () => {
		const logged = vi.fn();
		const thrown = new TypeError('x is not a function');
		await offlinePageError(unknown(thrown), { ...offline, log: logged });
		await offlinePageError(unknown(chromium), { ...answering, log: logged });
		expect(logged.mock.calls).toEqual([[thrown], [chromium]]);
		await offlinePageError(unknown(chromium), { ...unreachable, log: logged });
		expect(logged).toHaveBeenCalledTimes(2);
	});

	it('logs nothing for a page not found or an expected error, as the framework logs only unknown errors', async () => {
		const logged = vi.fn();
		const notFound = { kind: 'framework' as const, error: { status: 404, message: 'Not Found' } };
		const expected = { kind: 'app' as const, error: { message: 'Not found' } };
		expect(await offlinePageError(notFound, { ...answering, log: logged })).toBeUndefined();
		expect(await offlinePageError(expected, { ...answering, log: logged })).toBeUndefined();
		expect(logged).not.toHaveBeenCalled();
	});
});

describe('a page whose file a deploy replaced, in a tab opened before it', () => {
	const at = 'http://127.0.0.1/reels?x=1';
	const file = 'http://127.0.0.1/_app/immutable/nodes/8.later.abc.js';
	const chromium = unknown(new TypeError(`Failed to fetch dynamically imported module: ${file}`));
	const gone = (status = 404) => ({
		online: () => true,
		fetch: () => Promise.resolve(new Response('', { status })),
		timeout: () => new AbortController().signal,
		log: () => undefined,
		target: at
	});

	// Each test starts with no address marked.
	beforeEach(() => void reloadsAfterDeploy(at, 'link', true));

	it('is loaded afresh by the error page on a click, a form or back and forward', async () => {
		for (const type of ['link', 'form', 'popstate']) {
			expect(await offlinePageError(chromium, gone()), type).toBeUndefined();
			expect(reloadsAfterDeploy(at, type, true), type).toBe(true);
		}
	});

	it('is never loaded for a preload on hover or touch start, which shows no error page', async () => {
		// Kit preloads a link's page on hover or touch start; its error reaches the hook, but no
		// error page shows, and the hook itself loads nothing.
		const assign = vi.fn();
		vi.stubGlobal('location', { assign });
		for (const pointer of ['hover', 'touch start'])
			expect(await offlinePageError(chromium, gone()), pointer).toBeUndefined();
		expect(assign).not.toHaveBeenCalled();
		vi.unstubAllGlobals();
		// A click after the preload fails again, and that error page loads.
		await offlinePageError(chromium, gone());
		expect(reloadsAfterDeploy(at, 'link', true)).toBe(true);
	});

	it('is loaded afresh again after a second deploy in the same tab, for the same address', async () => {
		await offlinePageError(chromium, gone());
		expect(reloadsAfterDeploy(at, 'link', true)).toBe(true);
		// The fresh load reached the page; a later deploy replaces its file again.
		await offlinePageError(chromium, gone());
		expect(reloadsAfterDeploy(at, 'link', true)).toBe(true);
	});

	it('is never loaded for a page first load, a navigation the code started or another address, so it cannot loop', async () => {
		for (const [href, type] of [
			[at, null],
			[at, 'goto'],
			['http://127.0.0.1/search', 'link']
		] as const) {
			await offlinePageError(chromium, gone());
			expect(reloadsAfterDeploy(href, type, true), `${href} ${type}`).toBe(false);
		}
	});

	it('is loaded once per error, however often the error page asks', async () => {
		await offlinePageError(chromium, gone());
		expect(reloadsAfterDeploy(at, 'link', true)).toBe(true);
		expect(reloadsAfterDeploy(at, 'link', true)).toBe(false);
	});

	it('is never loaded offline, and stays marked for the return of the connection', async () => {
		await offlinePageError(chromium, gone());
		expect(reloadsAfterDeploy(at, 'link', false)).toBe(false);
		expect(reloadsAfterDeploy(at, 'link', true)).toBe(true);
	});

	it('is not loaded when the file answers', async () => {
		await offlinePageError(chromium, gone(200));
		expect(reloadsAfterDeploy(at, 'link', true)).toBe(false);
	});

	it('is never loaded for a first load, even of a marked address, so a fresh load cannot loop', async () => {
		await offlinePageError(chromium, gone());
		expect(reloadsAfterDeploy(at, 'enter', true)).toBe(false);
	});

	it('keeps the mark of a navigation whatever a preload of another page does meanwhile', async () => {
		// The reader clicks /reels and kit preloads /search on hover; the two checks overlap.
		const search = 'http://127.0.0.1/search';
		const held = () => {
			let answer: (r: Response) => void = () => undefined;
			const fetch = () => new Promise<Response>((done) => (answer = done));
			return { fetch, answer: (status: number) => answer(new Response('', { status })) };
		};
		for (const order of ['navigation first', 'preload first']) {
			const nav = held();
			const pre = held();
			const clicked = offlinePageError(chromium, { ...gone(), fetch: nav.fetch });
			const preloaded = offlinePageError(chromium, { ...gone(), fetch: pre.fetch, target: search });
			await Promise.resolve();
			if (order === 'navigation first') {
				nav.answer(404);
				await clicked;
				pre.answer(404);
				await preloaded;
			} else {
				pre.answer(404);
				await preloaded;
				nav.answer(404);
				await clicked;
			}
			expect(reloadsAfterDeploy(at, 'link', true), order).toBe(true);
			// A preload's error, of any kind, erases nothing either.
			await offlinePageError(chromium, gone());
			await offlinePageError(unknown(new TypeError('x is not a function')), {
				...gone(200),
				target: search
			});
			expect(reloadsAfterDeploy(at, 'link', true), order).toBe(true);
			void reloadsAfterDeploy(search, 'link', true);
		}
	});
});

describe('the error page heading', () => {
	it('says offline, unreachable, not found or something went wrong', () => {
		expect(errorHeading(500, PAGE_NOT_OFFLINE)).toBe('You are offline');
		expect(errorHeading(500, SERVER_UNREACHABLE)).toBe('The server could not be reached');
		expect(errorHeading(404, 'Not Found')).toBe('Page not found');
		expect(errorHeading(500, 'Internal Error')).toBe('Something went wrong');
	});
});
