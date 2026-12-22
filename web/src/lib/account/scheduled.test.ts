import { describe, expect, it } from 'vitest';
import { clearScheduled, noteScheduled, scheduled } from './scheduled.svelte.ts';

describe('the date a deletion was promised', () => {
	it('is kept for the sign in page after the request, and cleared once shown', () => {
		expect(scheduled.purgeAt).toBeNull();
		noteScheduled('2027-01-19T12:00:00Z');
		expect(scheduled.purgeAt).toBe('2027-01-19T12:00:00Z');
		clearScheduled();
		expect(scheduled.purgeAt).toBeNull();
	});
});
