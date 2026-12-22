// What the security settings say for each failure, keyed by the server's error code (DESIGN 4.4.3,
// DECISIONS Revision 26). The server's own message is never shown.

import { ApiFailure } from '#lib/api/client.ts';
import { GENERIC, errorMessage, retryWait } from '#lib/auth/errors.ts';
import { NoPasskey } from '../../../(auth)/passkey/ceremonies.ts';
import {
	TOO_MANY_OPEN,
	TOOK_TOO_LONG,
	promptMessage,
	signInMessage
} from '../../../(auth)/passkey/messages.ts';

export type SecurityAction = 'add' | 'remove' | 'password' | 'codes' | 'end-session' | 'load';

export const NO_WAY_TO_CONFIRM =
	'You need your password, or a passkey this browser can use, to confirm this change.';
export const STEP_UP_AGAIN = 'Your confirmation has run out. Confirm again to go on.';
export const WRONG_PASSWORD = 'Wrong password.';
export const LAST_FACTOR =
	'This passkey is your only way to sign in. Set a password or add another passkey first, then remove it.';
export const PASSKEY_LIMIT =
	'You have 10 passkeys, the most an account can hold. Remove one first.';
export const NOT_DISCOVERABLE_ADD =
	'This passkey cannot sign you in without a username, so it was not added. Use one that your device or password manager keeps.';

export function securityMessage(action: SecurityAction, failure: unknown): string {
	const prompt = promptMessage(failure);
	if (prompt) return prompt;
	if (!(failure instanceof ApiFailure)) return GENERIC;
	const wait = retryWait(failure);
	if (wait) return wait.words;
	const code = failure.code;
	if (code === 'step_up_required') return STEP_UP_AGAIN;
	if (code === 'invalid_credentials')
		return action === 'password' ? 'Wrong current password.' : WRONG_PASSWORD;
	if (code === 'conflict') {
		if (action === 'remove') return LAST_FACTOR;
		if (failure.extra?.limit === 'passkeys') return PASSKEY_LIMIT;
		if (failure.extra?.limit === 'passkey_ceremonies') return TOO_MANY_OPEN;
	}
	if (action === 'add') {
		if (failure.extra?.reason === 'not_discoverable') return NOT_DISCOVERABLE_ADD;
		if (code === 'validation_failed')
			return 'This passkey could not be added. The name may be too long, or the passkey may already be on your account.';
		if (code === 'not_found') return TOOK_TOO_LONG;
	}
	if (action === 'remove' && code === 'not_found') return 'This passkey was already removed.';
	if (action === 'end-session' && code === 'not_found') return 'This session has already ended.';
	if (action === 'password' && code === 'validation_failed')
		return 'Use a new password of 12 to 128 characters. Letters outside the basic Latin alphabet and emoji count as more than one.';
	return errorMessage('me', failure, { minAge: 0, mode: 'open' });
}

// A failed passkey step up.
export function stepUpMessage(failure: unknown): string {
	if (failure instanceof NoPasskey)
		return 'Your account has no passkey. Confirm with your password.';
	if (failure instanceof ApiFailure && failure.code === 'invalid_credentials')
		return 'This passkey was not accepted.';
	if (failure instanceof ApiFailure && failure.code === 'forbidden')
		return 'This action is not allowed.';
	return signInMessage(failure);
}
