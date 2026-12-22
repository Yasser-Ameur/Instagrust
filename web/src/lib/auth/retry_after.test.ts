import { afterEach, describe, expect, it, vi } from 'vitest';
import { failureFrom } from '#lib/api/client.ts';
import { retryWait } from './errors.ts';

function limited(retryAfter: string): Response {
	return new Response(JSON.stringify({ error: { code: 'rate_limited', message: 'slow down' } }), {
		status: 429,
		headers: { 'Content-Type': 'application/json', 'Retry-After': retryAfter }
	});
}

afterEach(() => {
	vi.useRealTimers();
});

describe('Retry-After', () => {
	it('reads whole seconds', async () => {
		expect((await failureFrom(limited('45'))).retryAfter).toBe(45);
	});

	it('reads an HTTP date as the seconds from now', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(new Date('2026-12-06T10:00:00Z'));
		const failure = await failureFrom(limited('Sun, 06 Dec 2026 10:02:00 GMT'));
		expect(failure.retryAfter).toBe(120);
		expect(retryWait(failure)?.words).toBe('Too many attempts. Try again in 2 minutes.');
	});

	it('clamps a date in the past to the 10 second fallback', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(new Date('2026-12-06T10:00:00Z'));
		const failure = await failureFrom(limited('Sun, 06 Dec 2026 09:00:00 GMT'));
		expect(retryWait(failure)?.ms).toBe(10_000);
	});

	it('treats a date far ahead like a long numeric wait', async () => {
		vi.useFakeTimers();
		vi.setSystemTime(new Date('2026-12-06T10:00:00Z'));
		const failure = await failureFrom(limited('Mon, 07 Dec 2026 10:00:00 GMT'));
		expect(failure.retryAfter).toBe(86_400);
		expect(retryWait(failure)?.words).toBe('Too many attempts. Try again in more than an hour.');
	});

	it('ignores a value that is neither', async () => {
		expect((await failureFrom(limited('soon'))).retryAfter).toBeNull();
	});
});
