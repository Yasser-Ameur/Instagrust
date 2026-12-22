import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { UserBrief } from '#lib/api/types.ts';
import { UserSearch, moveFocus } from './search.ts';
import { deferred, flush, manualClock, user } from './test-support.ts';

afterEach(() => {
	vi.unstubAllGlobals();
});

function setup() {
	const clock = manualClock();
	const calls: {
		q: string;
		signal: AbortSignal;
		answer: ReturnType<typeof deferred<UserBrief[]>>;
	}[] = [];
	const search = vi.fn((q: string, signal: AbortSignal) => {
		const answer = deferred<UserBrief[]>();
		calls.push({ q, signal, answer });
		return answer.promise;
	});
	const s = new UserSearch({ search, timer: clock.timer, now: clock.now, debounceMs: 250 });
	return { clock, calls, search, s };
}

describe('user search: debounce', () => {
	it('sends one request for fast typing, with the last query', async () => {
		const t = setup();
		for (const q of ['a', 'ad', 'ada', 'ada_', 'ada_l']) {
			t.s.input(q);
			await t.clock.advance(100);
		}
		await t.clock.advance(250);
		expect(t.calls.map((c) => c.q)).toEqual(['ada_l']);
	});

	it('trims the query and sends nothing for an empty one', async () => {
		const t = setup();
		t.s.input('   ');
		await t.clock.advance(1000);
		expect(t.search).not.toHaveBeenCalled();
		expect(t.s.snapshot.status).toBe('idle');
		t.s.input('  ada ');
		await t.clock.advance(250);
		expect(t.calls[0].q).toBe('ada');
	});

	it('sends nothing for a query longer than 30 characters, the server rule', async () => {
		const t = setup();
		t.s.input('x'.repeat(31));
		await t.clock.advance(1000);
		expect(t.search).not.toHaveBeenCalled();
		expect(t.s.snapshot.status).toBe('too_long');
		t.s.input('x'.repeat(30));
		await t.clock.advance(250);
		expect(t.search).toHaveBeenCalledTimes(1);
	});
});

describe('user search: the latest query wins', () => {
	it('aborts the previous request and drops its late answer', async () => {
		const t = setup();
		t.s.input('ad');
		await t.clock.advance(250);
		t.s.input('ada');
		await t.clock.advance(250);
		expect(t.calls.map((c) => c.q)).toEqual(['ad', 'ada']);
		expect(t.calls[0].signal.aborted).toBe(true);
		t.calls[1].answer.resolve([user('2', 'ada')]);
		await flush();
		t.calls[0].answer.resolve([user('1', 'adam'), user('2', 'ada')]);
		await flush();
		expect(t.s.snapshot.query).toBe('ada');
		expect(t.s.snapshot.results.map((u) => u.username)).toEqual(['ada']);
		expect(t.s.snapshot.status).toBe('done');
	});

	it('drops an answer that arrives after the box was cleared', async () => {
		const t = setup();
		t.s.input('ada');
		await t.clock.advance(250);
		t.s.input('');
		t.calls[0].answer.resolve([user('2', 'ada')]);
		await flush();
		expect(t.s.snapshot.results).toEqual([]);
		expect(t.s.snapshot.status).toBe('idle');
	});

	it('shows at most 20 users', async () => {
		const t = setup();
		t.s.input('u');
		await t.clock.advance(250);
		t.calls[0].answer.resolve(Array.from({ length: 25 }, (_, i) => user(String(i))));
		await flush();
		expect(t.s.snapshot.results).toHaveLength(20);
	});

	it('keeps the rate limit failure for its message', async () => {
		const t = setup();
		t.s.input('ada');
		await t.clock.advance(250);
		t.calls[0].answer.reject(new ApiFailure('rate_limited', 429, 'slow', 30));
		await flush();
		expect(t.s.snapshot.status).toBe('error');
		expect(t.s.snapshot.failure?.retryAfter).toBe(30);
	});

	it('sends the next query only once the Retry-After of a 429 has passed', async () => {
		const t = setup();
		t.s.input('ada');
		await t.clock.advance(250);
		t.calls[0].answer.reject(new ApiFailure('rate_limited', 429, 'slow', 30));
		await flush();
		await t.clock.advance(1000);
		t.s.input('adam');
		await t.clock.advance(250);
		expect(t.calls).toHaveLength(1);
		expect(t.s.snapshot.failure?.code).toBe('rate_limited');
		await t.clock.advance(28_749);
		expect(t.calls).toHaveLength(1);
		await t.clock.advance(1);
		expect(t.calls.map((c) => c.q)).toEqual(['ada', 'adam']);
	});

	it('stores no query in localStorage or sessionStorage', async () => {
		const setItem = vi.fn();
		const storage = {
			setItem,
			getItem: () => null,
			removeItem: vi.fn(),
			clear: vi.fn(),
			key: () => null,
			length: 0
		};
		vi.stubGlobal('localStorage', storage);
		vi.stubGlobal('sessionStorage', storage);
		const t = setup();
		t.s.input('ada');
		await t.clock.advance(250);
		t.calls[0].answer.resolve([user('2', 'ada')]);
		await flush();
		expect(t.s.snapshot.status).toBe('done');
		expect(setItem).not.toHaveBeenCalled();
	});
});

describe('user search: keyboard navigation', () => {
	it('moves between the box (-1) and the results', () => {
		expect(moveFocus(-1, 'ArrowDown', 3)).toBe(0);
		expect(moveFocus(0, 'ArrowDown', 3)).toBe(1);
		expect(moveFocus(2, 'ArrowDown', 3)).toBe(2);
		expect(moveFocus(1, 'ArrowUp', 3)).toBe(0);
		expect(moveFocus(0, 'ArrowUp', 3)).toBe(-1);
		expect(moveFocus(-1, 'ArrowUp', 3)).toBeNull();
		expect(moveFocus(1, 'Home', 3)).toBe(0);
		expect(moveFocus(0, 'End', 3)).toBe(2);
		expect(moveFocus(2, 'Escape', 3)).toBe(-1);
		expect(moveFocus(-1, 'ArrowDown', 0)).toBeNull();
		expect(moveFocus(0, 'a', 3)).toBeNull();
	});
});
