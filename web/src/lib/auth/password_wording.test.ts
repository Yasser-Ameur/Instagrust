// The password rule counts bytes, and every place that states it says which characters count as
// more than one: letters outside the basic Latin alphabet, not only accented ones, and emoji.
import { describe, expect, it } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { securityMessage } from '../../routes/(app)/settings/security/messages.ts';
import { recoverMessage } from '../../routes/(auth)/passkey/messages.ts';
import { PASSWORD_HINT, passwordProblem } from './password.ts';

const SAID = 'Letters outside the basic Latin alphabet and emoji count as more than one.';
const invalid = new ApiFailure('validation_failed', 422, 'validation_failed');

describe('the password rule in words', () => {
	it('is the same sentence at sign up, on a password change and at recovery', () => {
		expect(PASSWORD_HINT).toBe(`12 to 128 characters. ${SAID}`);
		expect(passwordProblem('a')).toBe(`Too short. Use ${PASSWORD_HINT}`);
		expect(securityMessage('password', invalid)).toContain(
			`a new password of 12 to 128 characters. ${SAID}`
		);
		expect(recoverMessage(invalid)).toContain(`a new password of 12 to 128 characters. ${SAID}`);
	});

	it('names no accented letters', () => {
		for (const text of [
			PASSWORD_HINT,
			securityMessage('password', invalid),
			recoverMessage(invalid)
		]) {
			expect(text).not.toMatch(/accent/i);
		}
	});
});
