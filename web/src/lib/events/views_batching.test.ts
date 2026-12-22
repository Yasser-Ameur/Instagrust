import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ViewReport } from './views.ts';

// POST /events/views (DESIGN 4.4.3, DECISIONS Revision 27): reports go out in batches of at most
// 100 items, at the latest 10 s after the first of a batch was made, and at once when the page is
// hidden. The module keeps its queue between calls, so each test imports a fresh copy.

type Call = { url: string; init: RequestInit };

const RID = 'ab'.repeat(16);
let views: typeof import('./views.ts');
let answers: (Response | Error)[];
let calls: Call[];

function report(n: number, over: Partial<ViewReport> = {}): ViewReport {
	return {
		request_id: RID,
		post_id: String(1000 + n),
		position: n,
		dwell_ms: 1500,
		watch_ms: null,
		video_duration_ms: null,
		completed: false,
		...over
	};
}

const items = (call: Call) => JSON.parse(String(call.init.body)).items as ViewReport[];
const tick = (ms = 0) => vi.advanceTimersByTimeAsync(ms);

function status(code: number, headers: Record<string, string> = {}): Response {
	return new Response(
		code === 204 ? null : JSON.stringify({ error: { code: 'x', message: 'x' } }),
		{
			status: code,
			headers
		}
	);
}

beforeEach(async () => {
	vi.useFakeTimers();
	answers = [];
	calls = [];
	vi.stubGlobal('fetch', (url: string, init: RequestInit) => {
		calls.push({ url, init });
		const next = answers.shift() ?? status(204);
		return next instanceof Error ? Promise.reject(next) : Promise.resolve(next);
	});
	vi.resetModules();
	views = await import('./views.ts');
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe('reportView batching', () => {
	it('sends what was reported 10 s after the first report, in one request', async () => {
		views.reportView(report(1));
		await tick(4_000);
		views.reportView(report(2));
		await tick(5_999);
		expect(calls).toHaveLength(0);
		await tick(1);
		expect(calls).toHaveLength(1);
		expect(calls[0].url).toBe('/api/v1/events/views');
		expect(calls[0].init.method).toBe('POST');
		expect(calls[0].init.credentials).toBe('same-origin');
		expect((calls[0].init.headers as Record<string, string>)['Content-Type']).toBe(
			'application/json'
		);
		expect(JSON.parse(String(calls[0].init.body))).toEqual({ items: [report(1), report(2)] });
		await tick(60_000);
		expect(calls).toHaveLength(1);
	});

	it('sends at once when 100 reports wait, and the 101st waits for its own 10 s', async () => {
		for (let i = 0; i < 101; i++) views.reportView(report(i));
		await tick();
		expect(calls).toHaveLength(1);
		expect(items(calls[0])).toHaveLength(100);
		await tick(9_999);
		expect(calls).toHaveLength(1);
		await tick(1);
		expect(calls).toHaveLength(2);
		expect(items(calls[1]).map((v) => v.position)).toEqual([100]);
	});

	it('never puts more than 100 reports in one request', async () => {
		for (let i = 0; i < 250; i++) views.reportView(report(i));
		await tick(30_000);
		expect(calls.map((c) => items(c).length)).toEqual([100, 100, 50]);
		const sent = calls.flatMap((c) => items(c).map((v) => v.position));
		expect(sent).toEqual(Array.from({ length: 250 }, (_, i) => i));
	});

	it('sends nothing when nothing was reported', async () => {
		views.flushViews();
		await tick(60_000);
		expect(calls).toHaveLength(0);
	});

	it('sends at once with keepalive when the page is hidden', async () => {
		const doc = Object.assign(new EventTarget(), { visibilityState: 'visible' });
		vi.stubGlobal('document', doc);
		views.reportView(report(1));
		await tick(1_000);
		expect(calls).toHaveLength(0);
		doc.visibilityState = 'hidden';
		doc.dispatchEvent(new Event('visibilitychange'));
		await tick();
		expect(calls).toHaveLength(1);
		expect(calls[0].init.keepalive).toBe(true);
		expect(items(calls[0])).toEqual([report(1)]);
		await tick(60_000);
		expect(calls).toHaveLength(1);
	});

	it('drops a batch the server refused, since sending it again cannot succeed', async () => {
		answers.push(status(422));
		views.reportView(report(1));
		await tick(10_000);
		expect(calls).toHaveLength(1);
		views.reportView(report(2));
		await tick(10_000);
		expect(calls).toHaveLength(2);
		expect(items(calls[1])).toEqual([report(2)]);
	});

	it('sends a batch again 10 s after the server or the network failed', async () => {
		answers.push(status(503), new TypeError('Failed to fetch'));
		views.reportView(report(1));
		await tick(10_000);
		expect(calls).toHaveLength(1);
		views.reportView(report(2));
		await tick(9_999);
		expect(calls).toHaveLength(1);
		await tick(1);
		expect(calls).toHaveLength(2);
		expect(items(calls[1])).toEqual([report(1), report(2)]);
		await tick(10_000);
		expect(calls).toHaveLength(3);
		expect(items(calls[2])).toEqual([report(1), report(2)]);
		await tick(60_000);
		expect(calls).toHaveLength(3);
	});

	it('waits the Retry-After of a 429, even when 100 reports wait', async () => {
		answers.push(status(429, { 'Retry-After': '30' }));
		views.reportView(report(0));
		await tick(10_000);
		expect(calls).toHaveLength(1);
		for (let i = 1; i < 120; i++) views.reportView(report(i));
		await tick(29_999);
		expect(calls).toHaveLength(1);
		await tick(1);
		expect(calls.slice(1).map((c) => items(c).length)).toEqual([100]);
		await tick(10_000);
		expect(calls.slice(1).map((c) => items(c).length)).toEqual([100, 20]);
	});

	it('sends one report per request id and post', async () => {
		views.reportView(report(1));
		views.reportView(report(1, { dwell_ms: 99 }));
		views.reportView(report(1, { request_id: 'cd'.repeat(16) }));
		await tick(10_000);
		expect(items(calls[0]).map((v) => [v.request_id, v.dwell_ms])).toEqual([
			[RID, 1500],
			['cd'.repeat(16), 1500]
		]);
	});

	it('keeps out a report with no request id or no post id', async () => {
		views.reportView(report(1, { request_id: '' }));
		views.reportView(report(2, { request_id: 'xyz' }));
		views.reportView(report(3, { post_id: 'abc' }));
		await tick(60_000);
		expect(calls).toHaveLength(0);
	});

	it('sends whole numbers the server accepts: never negative, never past its columns', async () => {
		views.reportView(
			report(1, {
				position: 40_000,
				dwell_ms: -5,
				watch_ms: 1234.7,
				video_duration_ms: Number.NaN
			})
		);
		await tick(10_000);
		expect(items(calls[0])[0]).toMatchObject({
			position: 32_767,
			dwell_ms: 0,
			watch_ms: 1235,
			video_duration_ms: null
		});
	});
});
