import { describe, expect, it } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import {
	DELETE_WORDS,
	EXPORT_WORDS,
	PENDING_WORDS,
	day,
	deletionFailure,
	keptItems,
	exportFailure,
	restoreFailure,
	span,
	usernameMatches,
	when
} from './words.ts';

const fail = (code: string, status: number, message = code, retryAfter: number | null = null) =>
	new ApiFailure(code, status, message, retryAfter);

describe('dates and waits', () => {
	it('writes a date and a time in words, in the zone asked for', () => {
		expect(when('2027-01-19T14:05:00Z', 'UTC')).toBe('19 January 2027 at 14:05');
		expect(day('2027-01-19T14:05:00Z', 'UTC')).toBe('19 January 2027');
		expect(when('2027-01-19T23:30:00Z', 'Europe/Zurich')).toBe('20 January 2027 at 00:30');
	});

	it('writes a wait in whole units, rounding up', () => {
		expect(span(1)).toBe('1 second');
		expect(span(45)).toBe('45 seconds');
		expect(span(61)).toBe('2 minutes');
		expect(span(360)).toBe('6 minutes');
		expect(span(3600)).toBe('1 hour');
		expect(span(5400)).toBe('2 hours');
	});

	it('compares the username as the server does, whatever the case, and never an empty one', () => {
		expect(usernameMatches('Ada_1', 'ada_1')).toBe(true);
		expect(usernameMatches(' ada_1', 'ada_1')).toBe(false);
		expect(usernameMatches('', '')).toBe(false);
		expect(usernameMatches('ada', 'ada_1')).toBe(false);
	});
});

describe('what the delete screen says about signing out', () => {
	it('promises only what the app does: this browser at once, other browsers when they next talk', () => {
		const first = DELETE_WORDS.now.items[0];
		expect(first).toContain('Tabs of this browser are signed out within seconds');
		expect(first).toContain('other browsers and devices');
		expect(first).toContain('the next time they are opened or talk to the server');
		expect(first).not.toContain('every device');
	});
});

describe('what a failed export says', () => {
	it('names the day rule for a 409', () => {
		expect(exportFailure(fail('conflict', 409))).toContain('once every 24 hours');
	});

	it('says when the next export is possible, when the server gives the time', () => {
		const failure = new ApiFailure('conflict', 409, 'conflict', null, {
			available_at: '2027-01-19T14:05:00Z'
		});
		const words = exportFailure(failure);
		expect(words).toContain(`You can ask again on ${when('2027-01-19T14:05:00Z')}.`);
		expect(words).toContain('once every 24 hours');
	});

	it('names the wait for a 429', () => {
		expect(exportFailure(fail('rate_limited', 429, 'too many requests', 3594))).toContain(
			'Try again in 1 hour.'
		);
	});

	it('says what happened when the server cannot be reached or the session ended', () => {
		expect(exportFailure(fail('unavailable', 0))).toContain('could not be reached');
		expect(exportFailure(fail('unauthenticated', 401))).toContain('signed out');
	});
});

describe('what a failed deletion says', () => {
	it('has its own sentence for the limit of 3 requests an hour, with the wait', () => {
		const words = deletionFailure(
			fail('rate_limited', 429, 'too many requests for this account, try again in an hour', 3600)
		);
		expect(words).toContain('3 times in the last hour');
		// The server names the whole hour as the most it can take.
		expect(words).toContain('Try again in at most 1 hour.');
	});

	it('has another for the limiter of the confirmation, with its own wait', () => {
		const words = deletionFailure(fail('rate_limited', 429, 'too many requests', 360));
		expect(words).toContain('Too many tries to confirm');
		expect(words).toContain('6 minutes');
		expect(words).not.toContain('3 times');
	});

	it('tells a wrong password, an expired confirmation and a wrong username apart', () => {
		expect(deletionFailure(fail('invalid_credentials', 401))).toBe('Wrong password.');
		expect(deletionFailure(fail('step_up_required', 403))).toContain('Confirm again');
		expect(deletionFailure(fail('validation_failed', 422))).toContain('username');
	});
});

describe('what a failed restore says', () => {
	it('says the deletion is no longer pending for a 404', () => {
		expect(restoreFailure(fail('not_found', 404))).toContain('no longer scheduled for deletion');
	});

	it('has the limit sentence for restores, with the wait', () => {
		const words = restoreFailure(
			fail('rate_limited', 429, 'too many requests for this account, try again in an hour', 3600)
		);
		expect(words).toContain('3 times in the last hour');
		expect(words).toContain('Try again in at most 1 hour.');
	});
});

describe('the sentences of the screens', () => {
	const all = (value: unknown): string[] =>
		typeof value === 'string'
			? [value]
			: typeof value === 'function'
				? []
				: Array.isArray(value)
					? value.flatMap(all)
					: value && typeof value === 'object'
						? Object.values(value).flatMap(all)
						: [];

	it('use no dash as punctuation', () => {
		for (const text of [...all(DELETE_WORDS), ...all(EXPORT_WORDS), ...all(PENDING_WORDS)]) {
			expect(text, text).not.toMatch(/[–—]| - /);
		}
	});

	it('state no span of time the server sets, and say what stays and why, the chats and the recovery key', () => {
		const text = all(DELETE_WORDS).join('\n');
		expect(text).not.toMatch(/\b\d+ (?:years|days)\b(?! of the)/);
		expect(text).toContain('the privacy notice');
		expect(text).toContain('records of decisions');
		expect(text).toContain('cannot be deleted');
		expect(text).toContain('recovery key');
		expect(text).toContain('username');
	});

	it('say what the export holds and how long its link works', () => {
		const text = all(EXPORT_WORDS).join('\n');
		expect(text).not.toMatch(/within 24 hours|\b7 days\b/);
		expect(text).toContain('once every 24 hours');
		expect(text).toContain('largest');
	});

	it('write the date the account is erased into the pending screen', () => {
		expect(PENDING_WORDS.erased('19 January 2027 at 14:05')).toContain('19 January 2027 at 14:05');
	});
});

describe('what is kept after erasure when learned ranking is configured', () => {
	it('adds the profile and the training rows, with the days the server publishes', () => {
		const plain = keptItems(null);
		expect(plain).toEqual(DELETE_WORDS.kept.items);
		const item = keptItems(14).filter(
			(i) => !(DELETE_WORDS.kept.items as readonly string[]).includes(i)
		);
		expect(item).toHaveLength(1);
		expect(item[0]).toContain('profile');
		expect(item[0]).toContain('training files');
		expect(item[0]).toContain('until the operator rebuilds the files without you');
		expect(item[0]).toContain('at most 14 days after they were built');
		expect(item[0]).not.toMatch(/[–—]| - /);
		expect(keptItems(1).join(' ')).toContain('at most 1 day after they were built');
	});

	it('adds nothing for a figure that is not a whole number of days', () => {
		for (const bad of [undefined, 0, -3, 1.5, Number.NaN]) {
			expect(keptItems(bad)).toEqual(DELETE_WORDS.kept.items);
		}
	});
});
