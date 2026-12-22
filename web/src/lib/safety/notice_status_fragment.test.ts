import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { ApiFailure } from '#lib/api/client.ts';
import { loadNoticeStatus, noticeStatusPath, tokenFromHash } from './status.ts';
import { STATUS_TEXT } from './sentences.ts';

vi.mock('$app/state', () => ({
	page: { params: { id: '812' }, url: new URL('http://localhost/notices/812') }
}));

const TOKEN = 'Zm9vYmFy'.repeat(5) + 'Zm9';
const open = {
	id: '812',
	state: 'open',
	received_at: '2026-12-14T10:00:00Z',
	decided_at: null,
	decision: null
};

describe('the token in the fragment', () => {
	it('is the 43 characters of base64url after the #, and nothing else', () => {
		expect(TOKEN).toHaveLength(43);
		expect(tokenFromHash(`#${TOKEN}`)).toBe(TOKEN);
		expect(tokenFromHash(`#${'a-_Z0'.repeat(8)}abc`)).toHaveLength(43);
	});

	it.each([
		['no fragment', ''],
		['an empty fragment', '#'],
		['a short token', '#abc'],
		['a long token', `#${TOKEN}A`],
		['padding', `#${TOKEN.slice(0, 42)}=`],
		['a character outside base64url', `#${TOKEN.slice(0, 42)}+`],
		['a named parameter', `#token=${TOKEN}`],
		['a query', `?token=${TOKEN}`]
	])('is none for %s', (_name, hash) => {
		expect(tokenFromHash(hash)).toBeNull();
	});
});

describe('the request', () => {
	it('names the notice and sends the token as the server reads it, in `token`', () => {
		expect(noticeStatusPath('812', TOKEN)).toBe(`/notices/812?token=${TOKEN}`);
	});
});

describe('loading the status', () => {
	afterEach(() => vi.unstubAllGlobals());

	const stubFetch = (answer: () => Response | Promise<Response>) => {
		const calls: string[] = [];
		vi.stubGlobal('fetch', (url: string) => {
			calls.push(url);
			return Promise.resolve(answer());
		});
		return calls;
	};
	const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
		new Response(JSON.stringify(body), { status, headers });

	it('shows the state and the decision of a notice, as text', async () => {
		const calls = stubFetch(() =>
			json(200, {
				...open,
				state: 'actioned',
				decided_at: '2026-12-15T09:00:00Z',
				decision: '<b>Removed</b> the post.'
			})
		);
		const view = await loadNoticeStatus('812', `#${TOKEN}`);
		expect(calls).toEqual([`/api/v1/notices/812?token=${TOKEN}`]);
		expect(view).toMatchObject({
			kind: 'status',
			state: 'actioned',
			decision: '<b>Removed</b> the post.',
			words: STATUS_TEXT.actioned
		});
	});

	it('says open while nobody decided, and dismissed in its own words', async () => {
		stubFetch(() => json(200, open));
		expect(await loadNoticeStatus('812', `#${TOKEN}`)).toMatchObject({
			state: 'open',
			words: STATUS_TEXT.open
		});
		stubFetch(() =>
			json(200, { ...open, state: 'dismissed', decided_at: open.received_at, decision: 'No.' })
		);
		expect(await loadNoticeStatus('812', `#${TOKEN}`)).toMatchObject({
			words: STATUS_TEXT.dismissed
		});
	});

	it('says one sentence for a missing token, a bad token, a wrong token and an unknown notice', async () => {
		const calls = stubFetch(() =>
			json(404, { error: { code: 'not_found', message: 'not found' } })
		);
		const missing = await loadNoticeStatus('812', '');
		const malformed = await loadNoticeStatus('812', '#nope');
		expect(calls).toEqual([]);
		const wrong = await loadNoticeStatus('812', `#${TOKEN}`);
		const unknown = await loadNoticeStatus('99999', `#${TOKEN}`);
		const badId = await loadNoticeStatus('x', `#${TOKEN}`);
		for (const view of [missing, malformed, wrong, unknown, badId])
			expect(view).toEqual({ kind: 'not_found', words: STATUS_TEXT.notFound });
		expect(calls).toHaveLength(2);
	});

	it('words a rate limit and a failure of the server, and never names the token', async () => {
		stubFetch(() =>
			json(429, { error: { code: 'rate_limited', message: 'x' } }, { 'Retry-After': '30' })
		);
		const limited = await loadNoticeStatus('812', `#${TOKEN}`);
		expect(limited).toEqual({
			kind: 'failed',
			words: 'Too many attempts. Try again in 30 seconds.'
		});
		stubFetch(() => json(500, { error: { code: 'internal', message: 'x' } }));
		const broken = await loadNoticeStatus('812', `#${TOKEN}`);
		expect(broken).toEqual({
			kind: 'failed',
			words: 'Something went wrong. Try again in a moment.'
		});
		for (const v of [limited, broken]) expect(JSON.stringify(v)).not.toContain(TOKEN);
	});

	it('treats an answer of an unknown shape as a failure', async () => {
		stubFetch(() => json(200, { id: '812', state: 'weird', received_at: 'x' }));
		const view = await loadNoticeStatus('812', `#${TOKEN}`);
		expect(view.kind).toBe('failed');
	});

	it('touches no storage and no history, and logs nothing', async () => {
		const touched: string[] = [];
		for (const name of ['localStorage', 'sessionStorage', 'indexedDB', 'caches'])
			vi.stubGlobal(
				name,
				new Proxy(
					{},
					{
						get() {
							touched.push(name);
							return undefined;
						}
					}
				)
			);
		const log = vi.spyOn(console, 'log').mockImplementation(() => {});
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const error = vi.spyOn(console, 'error').mockImplementation(() => {});
		for (const answer of [() => json(200, open), () => json(404, {}), () => json(500, {})]) {
			stubFetch(answer);
			await loadNoticeStatus('812', `#${TOKEN}`);
		}
		stubFetch(() => {
			throw new ApiFailure('unavailable', 0, 'x');
		});
		await loadNoticeStatus('812', `#${TOKEN}`).catch(() => {});
		expect(touched).toEqual([]);
		expect(log).not.toHaveBeenCalled();
		expect(warn).not.toHaveBeenCalled();
		expect(error).not.toHaveBeenCalled();
		log.mockRestore();
		warn.mockRestore();
		error.mockRestore();
	});
});

// The token stays in the address's fragment: these are the places a token could leak to, and the
// code of this screen names none of them.
describe('the code of the status screen', () => {
	const read = (rel: string) => readFileSync(new URL(rel, import.meta.url), 'utf8');
	const sources = {
		'status.ts': read('./status.ts'),
		'+page.svelte': read('../../routes/notices/[id]/+page.svelte')
	};

	it.each(Object.entries(sources))('%s uses no storage, history, cookie or console', (_n, code) => {
		for (const banned of [
			'localStorage',
			'sessionStorage',
			'indexedDB',
			'document.cookie',
			'pushState',
			'replaceState',
			'history.',
			'console.',
			'goto(',
			'sendBeacon',
			'{@html',
			'searchParams',
			'url.search'
		])
			expect(code, banned).not.toContain(banned);
	});

	it('puts the token in a request path only in status.ts, once', () => {
		expect(sources['status.ts'].match(/\?token=/g)).toHaveLength(1);
		expect(sources['+page.svelte']).not.toContain('token=');
	});

	it('renders no token on the server: the page waits for the browser to read its fragment', async () => {
		const { default: Page } = await import('../../routes/notices/[id]/+page.svelte');
		const html = render(Page, { props: {} }).body;
		expect(html).not.toContain(TOKEN);
		expect(html).toContain(STATUS_TEXT.title);
	});
});
