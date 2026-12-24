import { describe, expect, it } from 'vitest';
import { DELETE_WORDS, erasureLine, graceLead, graceWaitTitle } from './words.ts';

// 12 January 2027, 10:00 UTC.
const now = new Date('2027-01-12T10:00:00Z');

describe('the exact erase date on the delete screen', () => {
	it('names the day the wait ends, from the server figure', () => {
		expect(erasureLine(30, now, 'en-GB', 'UTC')).toBe(
			'Your account will be erased on 11 February 2027, or a little later if the server is busy.'
		);
		expect(erasureLine(7, now, 'en-GB', 'UTC')).toBe(
			'Your account will be erased on 19 January 2027, or a little later if the server is busy.'
		);
		expect(erasureLine(1, now, 'en-GB', 'UTC')).toContain('13 January 2027');
	});

	it('follows the server value, not a number written in the app', () => {
		expect(erasureLine(30, now, 'en-GB', 'UTC')).not.toBe(erasureLine(14, now, 'en-GB', 'UTC'));
	});

	it('writes the date in the language of the person', () => {
		expect(erasureLine(30, now, 'de-DE', 'UTC')).toContain('11. Februar 2027');
		expect(erasureLine(30, now, 'en-US', 'UTC')).toContain('February 11, 2027');
	});

	it('is absent when the server gave no figure, so the old wording stays', () => {
		for (const bad of [null, undefined, 0, -3, 1.5, Number.NaN, Number.POSITIVE_INFINITY]) {
			expect(erasureLine(bad as number | null, now, 'en-GB', 'UTC'), String(bad)).toBeNull();
		}
		expect(graceLead(null)).toBe(DELETE_WORDS.lead);
		expect(graceWaitTitle(null)).toBe(DELETE_WORDS.wait.title);
		// Without the server's number the words state none, so they cannot be wrong for this instance.
		expect(DELETE_WORDS.lead).not.toMatch(/\d/);
		expect(DELETE_WORDS.wait.title).not.toMatch(/\d/);
	});

	it('says the erasing usually comes within an hour and that a backlog can take longer', () => {
		expect(DELETE_WORDS.wait.items).toContain(
			'The erasing runs once an hour, so it usually comes within an hour after the date you are shown. A large backlog can take longer.'
		);
	});

	it('says a wait of N days where only the number is known', () => {
		expect(graceLead(14)).toContain('a wait of 14 days');
		expect(graceLead(14)).not.toContain('up to');
		expect(graceLead(14)).not.toContain('30');
		expect(graceLead(1)).toContain('a wait of 1 day');
		expect(graceWaitTitle(14)).toBe('During the wait of 14 days');
	});
});
