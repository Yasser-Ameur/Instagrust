// What the auth screens say for a failure. Every sentence comes from the tables below, keyed by
// the server's error code; the server's own message is never shown.

import { ApiFailure } from '#lib/api/client.ts';
import type { Meta } from '#lib/api/types.ts';

export type AuthForm = 'signup' | 'login' | 'logout' | 'me';

// Every route may answer these: a body the server could not read (400, 413, 415), a 429 where
// DESIGN 4.12 names a rate action, a failure of the server (500, 503), or no answer at all.
const ANY = [
	'bad_request',
	'payload_too_large',
	'unsupported_media_type',
	'rate_limited',
	'unavailable',
	'internal'
];

// The codes each route can return (DESIGN 4.4.1 and 4.4.3). A request that is not GET also gets
// 403 forbidden when its Origin does not match.
export const ROUTE_CODES: Record<AuthForm, string[]> = {
	signup: [...ANY, 'validation_failed', 'forbidden', 'under_minimum_age', 'username_taken'],
	login: [...ANY, 'invalid_credentials', 'forbidden'],
	logout: [...ANY, 'unauthenticated', 'forbidden'],
	me: [...ANY, 'unauthenticated', 'forbidden', 'validation_failed']
};

export const GENERIC = 'Something went wrong. Try again in a moment.';

const COMMON: Record<string, string> = {
	bad_request: 'The server could not read this request. Reload the page and try again.',
	payload_too_large: 'The server could not read this request. Reload the page and try again.',
	unsupported_media_type: 'The server could not read this request. Reload the page and try again.',
	unavailable: 'The server could not be reached. Check your connection and try again.',
	internal: GENERIC,
	unauthenticated: 'You are signed out. Sign in again.',
	forbidden: 'This action is not allowed.',
	validation_failed: 'Some details were not accepted. Check them and try again.'
};

type Context = { minAge: number; mode: Meta['signup_mode'] };

function signupMessage(code: string, ctx: Context): string | undefined {
	switch (code) {
		case 'username_taken':
			return 'That username is taken. Choose another.';
		case 'under_minimum_age':
			return `You need to be at least ${ctx.minAge} to sign up.`;
		case 'forbidden':
			// 403 at sign up is the invite in invite mode and closed sign up in closed mode; in open
			// mode it can only be a refused request, such as a wrong Origin.
			return ctx.mode === 'closed'
				? 'Sign up is closed right now.'
				: ctx.mode === 'invite'
					? 'This invite code is not valid or was already used.'
					: 'Sign up was refused. Reload the page and try again.';
		case 'validation_failed':
			return 'Some details were not accepted. Check each field, reload the page if the terms changed, and try again.';
	}
}

function loginMessage(code: string): string | undefined {
	switch (code) {
		// The same words for an unknown username and a wrong password: the server answers both
		// with this one code, and the screen must not tell them apart either.
		case 'invalid_credentials':
			return 'Wrong username or password.';
		// The server has no code of its own for a suspended account (DESIGN 4.4.3 answers 403
		// forbidden), so the words stay neutral.
		case 'forbidden':
			return 'You cannot sign in with this account right now.';
	}
}

const DEFAULT_WAIT_S = 10;

function plural(n: number, unit: string): string {
	return `${n} ${unit}${n === 1 ? '' : 's'}`;
}

// A 429's wait in words, and how long the submit button stays disabled. The API client reads
// Retry-After as seconds or as an HTTP date; a missing, negative or zero value falls back to
// 10 seconds.
export function retryWait(failure: unknown): { words: string; ms: number } | null {
	if (!(failure instanceof ApiFailure) || failure.code !== 'rate_limited') return null;
	const named = failure.retryAfter !== null && failure.retryAfter > 0;
	// With no wait named, the button is held a short while and no time is promised.
	return {
		words: `Too many attempts. Try again ${waitFrom(failure.retryAfter)}.`,
		ms: (named ? (failure.retryAfter ?? 0) : DEFAULT_WAIT_S) * 1000
	};
}

// "in 5 minutes" for the wait a 429 named, "later" when it named none.
export function waitFrom(seconds: number | null): string {
	if (seconds === null || seconds <= 0) return 'later';
	const span =
		seconds < 60
			? plural(seconds, 'second')
			: seconds < 3600
				? plural(Math.ceil(seconds / 60), 'minute')
				: seconds === 3600
					? '1 hour'
					: 'more than an hour';
	return `in ${span}`;
}

// The sentence for a failure of one of the auth requests. A failure that carries its own fixed
// words (IdentityFailure, written by this app) keeps them; any other error is generic.
export function errorMessage(form: AuthForm, failure: unknown, ctx: Context): string {
	if (failure instanceof ApiFailure) {
		const wait = retryWait(failure);
		if (wait) return wait.words;
		const specific =
			form === 'signup'
				? signupMessage(failure.code, ctx)
				: form === 'login'
					? loginMessage(failure.code)
					: undefined;
		return specific ?? COMMON[failure.code] ?? GENERIC;
	}
	if (
		failure instanceof Error &&
		(failure.name === 'IdentityFailure' || failure.name === 'UnconfirmedSignup')
	)
		return failure.message;
	return GENERIC;
}

// The longest delay one setTimeout honours; a longer one fires at once.
const MAX_TIMER_MS = 2 ** 31 - 1;

// Calls unlock after ms, re-arming the timer for waits longer than one timer allows. Returns a
// function that cancels it.
export function armUnlock(ms: number, unlock: () => void): () => void {
	const until = Date.now() + ms;
	let timer: ReturnType<typeof setTimeout>;
	const arm = () => {
		const left = until - Date.now();
		if (left <= 0) unlock();
		else timer = setTimeout(arm, Math.min(left, MAX_TIMER_MS));
	};
	arm();
	return () => clearTimeout(timer);
}
