import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { watchCounts } from './counters.ts';

// GET /stream/counters (DESIGN 4.5.2, DECISIONS Revision 28): the stream ends after 10 minutes
// and at the server's drain, and the client then reconnects with its current ids. These tests
// drive watchCounts against a fake fetch whose stream bodies the test writes and ends.

type Call = { url: string; init: RequestInit };
type Counts = { post_id: string; likes: number; comments: number };

const enc = new TextEncoder();

// An open event stream the test writes to and ends.
function stream() {
	let ctrl!: ReadableStreamDefaultController<Uint8Array>;
	const body = new ReadableStream<Uint8Array>({ start: (c) => void (ctrl = c) });
	return {
		response: new Response(body, {
			status: 200,
			headers: { 'Content-Type': 'text/event-stream' }
		}),
		send: (text: string) => ctrl.enqueue(enc.encode(text)),
		end: () => ctrl.close()
	};
}

function status(code: number, headers: Record<string, string> = {}): Response {
	return new Response(JSON.stringify({ error: { code: 'x', message: 'x' } }), {
		status: code,
		headers: { 'Content-Type': 'application/json', ...headers }
	});
}

// Each fetch takes the next answer of the queue; with none left it waits forever.
function fakeFetch(answers: (Response | Error)[]) {
	const calls: Call[] = [];
	vi.stubGlobal('fetch', (url: string, init: RequestInit) => {
		calls.push({ url, init });
		const next = answers.shift();
		if (next === undefined) return new Promise(() => {});
		return next instanceof Error ? Promise.reject(next) : Promise.resolve(next);
	});
	return calls;
}

const event = (c: Counts) => `event: counts\ndata: ${JSON.stringify(c)}\n\n`;
const tick = (ms = 0) => vi.advanceTimersByTimeAsync(ms);

// Lets `ms` pass on an open stream that sends its keepalive every 20 s, as the server does.
async function keepAlive(s: ReturnType<typeof stream>, ms: number): Promise<void> {
	for (let left = ms; left > 0; left -= 20_000) {
		await tick(Math.min(left, 20_000));
		s.send(': keepalive\n\n');
	}
	await tick();
}

beforeEach(() => {
	vi.useFakeTimers();
	// No jitter: every wait is its full length.
	vi.spyOn(Math, 'random').mockReturnValue(1);
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe('watchCounts', () => {
	it('opens one stream for the distinct ids and passes each counts event on', async () => {
		const s = stream();
		const calls = fakeFetch([s.response]);
		const got: Counts[] = [];
		const stop = watchCounts(['1', '2', '2', 'x', '3'], (c) => got.push(c));
		await tick();
		expect(calls).toHaveLength(1);
		expect(calls[0].url).toBe('/api/v1/stream/counters?post_ids=1,2,3');
		expect(calls[0].init.credentials).toBe('same-origin');
		expect((calls[0].init.headers as Record<string, string>).Accept).toBe('text/event-stream');
		// An event split across chunks, a keepalive, an unknown event, a broken body and CRLF lines.
		s.send('event: co');
		s.send('unts\ndata: {"post_id":"1","likes":3,"comments":1}\n\n: keepalive\n\n');
		s.send('event: other\ndata: {"post_id":"2","likes":9,"comments":9}\n\n');
		s.send('event: counts\ndata: {"post_id":"2","likes":"many"}\n\n');
		s.send('event: counts\r\ndata: {"post_id":"3","likes":0,"comments":4}\r\n\r\n');
		await tick();
		expect(got).toEqual([
			{ post_id: '1', likes: 3, comments: 1 },
			{ post_id: '3', likes: 0, comments: 4 }
		]);
		stop();
	});

	it('asks for at most 50 ids, the cap of the route', async () => {
		const calls = fakeFetch([stream().response]);
		const ids = Array.from({ length: 60 }, (_, i) => String(i + 1));
		const stop = watchCounts(ids, () => {});
		await tick();
		expect(calls[0].url).toBe(`/api/v1/stream/counters?post_ids=${ids.slice(0, 50).join(',')}`);
		stop();
	});

	it('opens nothing for an empty list', async () => {
		const calls = fakeFetch([]);
		const stop = watchCounts(['nope'], () => {});
		await tick(60_000);
		expect(calls).toHaveLength(0);
		stop();
	});

	it('reconnects with the same ids when the stream ends at its lifetime', async () => {
		const first = stream();
		const second = stream();
		const calls = fakeFetch([first.response, second.response]);
		const got: Counts[] = [];
		const stop = watchCounts(['7', '8'], (c) => got.push(c));
		await keepAlive(first, 600_000);
		first.end();
		await tick(999);
		expect(calls).toHaveLength(1);
		await tick(1);
		expect(calls).toHaveLength(2);
		expect(calls[1].url).toBe(calls[0].url);
		second.send(event({ post_id: '8', likes: 2, comments: 0 }));
		await tick();
		expect(got).toEqual([{ post_id: '8', likes: 2, comments: 0 }]);
		stop();
	});

	it('backs off, doubling up to 30 s, while the server cannot be reached', async () => {
		const down = () => new TypeError('Failed to fetch');
		const calls = fakeFetch([down(), down(), down(), down(), down(), down(), down()]);
		const stop = watchCounts(['7'], () => {});
		await tick();
		const at: number[] = [];
		for (let t = 0; t < 120_000; t += 500) {
			const before = calls.length;
			await tick(500);
			if (calls.length > before) at.push(t + 500);
		}
		// Waits of 1, 2, 4, 8, 16 and then 30 s.
		expect(at).toEqual([1_000, 3_000, 7_000, 15_000, 31_000, 61_000, 91_000]);
		stop();
	});

	it('backs off after a failure of the server and resets once a stream has lived', async () => {
		const ok = stream();
		const calls = fakeFetch([
			status(503),
			status(502),
			ok.response,
			status(503),
			stream().response
		]);
		const stop = watchCounts(['7'], () => {});
		await tick();
		await tick(1_000);
		expect(calls).toHaveLength(2);
		await tick(2_000);
		expect(calls).toHaveLength(3);
		// The stream lives a minute, so its end starts the waits again from 1 s.
		await keepAlive(ok, 60_000);
		ok.end();
		await tick(1_000);
		expect(calls).toHaveLength(4);
		// That reconnect fails, and the wait after it is the first one again.
		await tick(1_000);
		expect(calls).toHaveLength(5);
		stop();
	});

	it('counts a stream that ends at once as a failure', async () => {
		const quick = [stream(), stream(), stream()];
		const calls = fakeFetch(quick.map((s) => s.response));
		const stop = watchCounts(['7'], () => {});
		await tick();
		quick[0].end();
		await tick(1_000);
		expect(calls).toHaveLength(2);
		quick[1].end();
		await tick(1_999);
		expect(calls).toHaveLength(2);
		await tick(1);
		expect(calls).toHaveLength(3);
		stop();
	});

	it('waits the Retry-After of a 429 before it tries again', async () => {
		const calls = fakeFetch([status(429, { 'Retry-After': '30' }), stream().response]);
		const stop = watchCounts(['7'], () => {});
		await tick();
		await tick(29_999);
		expect(calls).toHaveLength(1);
		await tick(1);
		expect(calls).toHaveLength(2);
		stop();
	});

	it('waits 30 s after a 429 without Retry-After', async () => {
		const calls = fakeFetch([status(429), stream().response]);
		const stop = watchCounts(['7'], () => {});
		await tick();
		await tick(29_999);
		expect(calls).toHaveLength(1);
		await tick(1);
		expect(calls).toHaveLength(2);
		stop();
	});

	it.each([400, 401, 403, 404, 422])('stops for good on %i', async (code) => {
		const calls = fakeFetch([status(code), stream().response]);
		const stop = watchCounts(['7'], () => {});
		await tick(600_000);
		expect(calls).toHaveLength(1);
		stop();
	});

	it('reconnects when the stream goes silent past two keepalives', async () => {
		const quiet = stream();
		const calls = fakeFetch([quiet.response, stream().response]);
		const stop = watchCounts(['7'], () => {});
		await tick();
		quiet.send(': keepalive\n\n');
		await tick(44_999);
		expect(calls).toHaveLength(1);
		expect(calls[0].init.signal?.aborted).toBe(false);
		await tick(1);
		expect(calls[0].init.signal?.aborted).toBe(true);
		await tick(1_000);
		expect(calls).toHaveLength(2);
		stop();
	});

	it('stop aborts the stream, calls back nothing more and never reconnects', async () => {
		const s = stream();
		const calls = fakeFetch([s.response, stream().response]);
		const got: Counts[] = [];
		const stop = watchCounts(['7'], (c) => got.push(c));
		await tick();
		stop();
		expect(calls[0].init.signal?.aborted).toBe(true);
		try {
			s.send(event({ post_id: '7', likes: 1, comments: 1 }));
			s.end();
		} catch {
			// The reader already cancelled the body.
		}
		await tick(600_000);
		expect(got).toEqual([]);
		expect(calls).toHaveLength(1);
	});

	it('stop cancels a reconnect that is waiting', async () => {
		const calls = fakeFetch([status(503), stream().response]);
		const stop = watchCounts(['7'], () => {});
		await tick();
		stop();
		await tick(600_000);
		expect(calls).toHaveLength(1);
	});
});
