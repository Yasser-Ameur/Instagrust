import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { ROUTE_CODES, armUnlock, errorMessage, retryWait, type AuthForm } from './errors.ts';
import { IdentityFailure } from './signup.ts';

const SERVER_TEXT = '<b>server text</b>';
const ctx = { minAge: 16, mode: 'open' as const };

function failure(code: string, status = 400, retryAfter: number | null = null): ApiFailure {
	return new ApiFailure(code, status, SERVER_TEXT, retryAfter);
}

describe('auth error messages', () => {
	it('lists the codes of DESIGN 4.4.1 and 4.4.3 for the five routes', () => {
		expect(ROUTE_CODES.signup).toEqual(
			expect.arrayContaining([
				'validation_failed',
				'username_taken',
				'under_minimum_age',
				'forbidden',
				'rate_limited'
			])
		);
		expect(ROUTE_CODES.login).toEqual(
			expect.arrayContaining(['invalid_credentials', 'forbidden', 'rate_limited'])
		);
		expect(ROUTE_CODES.logout).toContain('unauthenticated');
		expect(ROUTE_CODES.me).toEqual(
			expect.arrayContaining(['unauthenticated', 'validation_failed'])
		);
		for (const codes of Object.values(ROUTE_CODES))
			expect(codes).toEqual(expect.arrayContaining(['bad_request', 'unavailable', 'internal']));
	});

	it('has a fixed sentence for every code each route can return, never the server text', () => {
		for (const [form, codes] of Object.entries(ROUTE_CODES) as [AuthForm, string[]][]) {
			for (const code of codes) {
				const text = errorMessage(form, failure(code, 400, 30), ctx);
				expect(text, `${form} ${code}`).toMatch(/^[A-Z].*\.$/);
				expect(text).not.toContain('server text');
				expect(text).not.toContain('<');
				expect(text).not.toContain(code);
			}
		}
	});

	it('answers a generic sentence for a code it does not know', () => {
		expect(errorMessage('login', failure('brand_new_code'), ctx)).toBe(
			'Something went wrong. Try again in a moment.'
		);
	});

	it('names the cause of a sign up refusal', () => {
		expect(errorMessage('signup', failure('username_taken', 409), ctx)).toContain('taken');
		expect(errorMessage('signup', failure('under_minimum_age', 403), ctx)).toContain('at least 16');
		expect(errorMessage('signup', failure('forbidden', 403), { ...ctx, mode: 'invite' })).toContain(
			'invite code'
		);
		expect(errorMessage('signup', failure('forbidden', 403), { ...ctx, mode: 'closed' })).toContain(
			'closed'
		);
	});

	it('says the same for an unknown username and a wrong password', () => {
		const unknown = new ApiFailure('invalid_credentials', 401, 'no such user');
		const wrong = new ApiFailure('invalid_credentials', 401, 'wrong username or password');
		expect(errorMessage('login', unknown, ctx)).toBe(errorMessage('login', wrong, ctx));
		expect(errorMessage('login', unknown, ctx)).toBe('Wrong username or password.');
	});

	it('reports the identity module failing in its own fixed words', () => {
		const text = errorMessage('signup', new IdentityFailure('load'), ctx);
		expect(text).toBe(new IdentityFailure('load').message);
	});

	it('reports a failure that is not from the server as generic', () => {
		expect(errorMessage('signup', new Error(SERVER_TEXT), ctx)).toBe(
			'Something went wrong. Try again in a moment.'
		);
	});
});

describe('rate limit answers', () => {
	it('turns Retry-After into a wait in words and the time to keep submit disabled', () => {
		expect(retryWait(failure('rate_limited', 429, 1))).toEqual({
			words: 'Too many attempts. Try again in 1 second.',
			ms: 1000
		});
		expect(retryWait(failure('rate_limited', 429, 45))?.words).toBe(
			'Too many attempts. Try again in 45 seconds.'
		);
		expect(retryWait(failure('rate_limited', 429, 60))?.words).toBe(
			'Too many attempts. Try again in 1 minute.'
		);
		expect(retryWait(failure('rate_limited', 429, 61))).toEqual({
			words: 'Too many attempts. Try again in 2 minutes.',
			ms: 61_000
		});
		expect(retryWait(failure('rate_limited', 429, 7200))?.words).toBe(
			'Too many attempts. Try again in more than an hour.'
		);
	});

	it('holds 10 seconds, and promises no time, when the 429 carries no Retry-After', () => {
		expect(retryWait(failure('rate_limited', 429, null))).toEqual({
			words: 'Too many attempts. Try again later.',
			ms: 10_000
		});
	});

	it('is null for any other failure', () => {
		expect(retryWait(failure('invalid_credentials', 401))).toBeNull();
		expect(retryWait(new Error('x'))).toBeNull();
	});

	it('is the message the forms show for a 429', () => {
		expect(errorMessage('login', failure('rate_limited', 429, 120), ctx)).toBe(
			'Too many attempts. Try again in 2 minutes.'
		);
	});
});

describe('forbidden and long waits', () => {
	it('names suspension only for sign in, and neutrally', () => {
		expect(errorMessage('login', failure('forbidden', 403), ctx)).toBe(
			'You cannot sign in with this account right now.'
		);
		expect(errorMessage('logout', failure('forbidden', 403), ctx)).not.toContain('suspended');
		expect(errorMessage('me', failure('forbidden', 403), ctx)).not.toContain('suspended');
	});

	it('gives the invite sentence only in invite mode', () => {
		const open = errorMessage('signup', failure('forbidden', 403), { ...ctx, mode: 'open' });
		expect(open).not.toContain('invite');
		expect(open).toBe('Sign up was refused. Reload the page and try again.');
	});

	it('says more than an hour above an hour, and the real wait up to it', () => {
		expect(retryWait(failure('rate_limited', 429, 3600))?.words).toBe(
			'Too many attempts. Try again in 1 hour.'
		);
		expect(retryWait(failure('rate_limited', 429, 3601))?.words).toBe(
			'Too many attempts. Try again in more than an hour.'
		);
		expect(retryWait(failure('rate_limited', 429, 3_000_000))?.ms).toBe(3_000_000_000);
	});

	it('falls back to 10 seconds for a negative or zero Retry-After', () => {
		expect(retryWait(failure('rate_limited', 429, -5))?.ms).toBe(10_000);
		expect(retryWait(failure('rate_limited', 429, 0))?.ms).toBe(10_000);
	});
});

describe('the submit lock', () => {
	afterEach(() => {
		vi.useRealTimers();
	});

	it('holds for a wait longer than one timer allows, re-arming as needed', () => {
		vi.useFakeTimers();
		const unlocked = vi.fn();
		armUnlock(3_000_000_000, unlocked);
		vi.advanceTimersByTime(2 ** 31 - 1);
		expect(unlocked).not.toHaveBeenCalled();
		vi.advanceTimersByTime(3_000_000_000 - (2 ** 31 - 1) - 1);
		expect(unlocked).not.toHaveBeenCalled();
		vi.advanceTimersByTime(1);
		expect(unlocked).toHaveBeenCalledTimes(1);
	});

	it('can be cancelled', () => {
		vi.useFakeTimers();
		const unlocked = vi.fn();
		const cancel = armUnlock(5000, unlocked);
		cancel();
		vi.advanceTimersByTime(10_000);
		expect(unlocked).not.toHaveBeenCalled();
	});
});
