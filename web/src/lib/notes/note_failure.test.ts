import { describe, expect, it } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { NOTE_PROBLEMS, noteFailure } from './notes.ts';

// What the person reads when sharing a note fails: the true reason, never the sentence that
// stands for every failure.
const refused = (reason: string | null): ApiFailure =>
	new ApiFailure('validation_failed', 422, 'x', null, reason === null ? null : { reason });

describe('a note the server refuses', () => {
	it('says what is wrong for each reason the server gives', () => {
		const reasons: [string, string][] = [
			['empty', NOTE_PROBLEMS.empty],
			['too_long', NOTE_PROBLEMS.too_long],
			['too_many', NOTE_PROBLEMS.too_many],
			['characters', NOTE_PROBLEMS.characters],
			['start', NOTE_PROBLEMS.start],
			['marks', NOTE_PROBLEMS.marks],
			['tags', NOTE_PROBLEMS.tags]
		];
		for (const [reason, sentence] of reasons) {
			expect(noteFailure(refused(reason), 'share')).toBe(sentence);
		}
	});

	it('still says it cannot be shared when the reason is one this screen does not know', () => {
		expect(noteFailure(refused('new_rule'), 'share')).toBe('This note cannot be shared.');
		expect(noteFailure(refused(null), 'share')).toBe('This note cannot be shared.');
	});

	it('never falls back to the sentence for an unknown failure', () => {
		const sentences = [
			noteFailure(refused('too_long'), 'share'),
			noteFailure(refused(null), 'share'),
			noteFailure(new ApiFailure('rate_limited', 429, 'x', 360), 'share'),
			noteFailure(new ApiFailure('not_found', 404, 'x'), 'share'),
			noteFailure(new ApiFailure('account_restricted', 403, 'x'), 'share')
		];
		for (const s of sentences) expect(s).not.toMatch(/Something went wrong/);
	});
});

describe('the limit on changing a note', () => {
	it('gives the wait in minutes and states no rate', () => {
		const wait = (s: number) => noteFailure(new ApiFailure('rate_limited', 429, 'x', s), 'share');
		expect(wait(360)).toBe('You have changed your note often. Try again in 6 minutes.');
		expect(wait(61)).toBe('You have changed your note often. Try again in 2 minutes.');
		expect(wait(60)).toBe('You have changed your note often. Try again in 1 minute.');
		expect(wait(20)).toBe('You have changed your note often. Try again in 20 seconds.');
		expect(noteFailure(new ApiFailure('rate_limited', 429, 'x'), 'share')).toBe(
			'You have changed your note often. Try again in a while.'
		);
		for (const s of [wait(360), wait(20)]) expect(s).not.toMatch(/\d+ notes|an hour|per hour/);
	});

	it('keeps the plain sentence for the other calls', () => {
		const e = new ApiFailure('rate_limited', 429, 'x', 20);
		expect(noteFailure(e)).toBe('Too many requests. Try again in 20 seconds.');
	});
});

describe('the other refusals of sharing', () => {
	it('has no sentence of its own for a 409, which no route of notes answers', () => {
		expect(noteFailure(new ApiFailure('conflict', 409, 'x'), 'share')).toBe(
			'Something went wrong. Try again in a moment.'
		);
	});

	it('says a restricted account cannot share a note right now', () => {
		expect(noteFailure(new ApiFailure('account_restricted', 403, 'x'), 'share')).toBe(
			'Your account is restricted, so you cannot share a note right now.'
		);
	});

	it('keeps its own sentence for an account the server no longer finds', () => {
		expect(noteFailure(new ApiFailure('not_found', 404, 'x'), 'share')).toBe(
			'Notes are not available for your account right now.'
		);
	});

	it('uses no dash as punctuation', () => {
		for (const s of Object.values(NOTE_PROBLEMS)) expect(s).not.toMatch(/[–—]| - /);
	});
});
