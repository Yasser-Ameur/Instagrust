// What the passkey and recovery screens say. Every sentence is fixed text keyed by the server's
// error code (DESIGN 4.4.3, DECISIONS Revision 26) or by what the browser's prompt answered; the
// server's own message is never shown.

import { ApiFailure } from '#lib/api/client.ts';
import { GENERIC, errorMessage, retryWait } from '#lib/auth/errors.ts';
import type { Meta } from '#lib/api/types.ts';
import { PasskeyCancelled, PasskeyDeviceError, PasskeyUnsupported } from './webauthn.ts';

export const UNSUPPORTED_SIGN_IN =
	'This browser cannot use passkeys. Sign in with your password instead.';
export const UNSUPPORTED_SIGN_UP =
	'This browser cannot use passkeys. Sign up with a password instead.';
export const UNSUPPORTED = 'This browser cannot use passkeys.';
export const CANCELLED =
	'The passkey request was cancelled or timed out, and nothing was changed. Try again when you are ready.';
export const ALREADY_ON_DEVICE =
	'This device already holds a passkey for your account. Use another device or security key.';
export const DEVICE_FAILED =
	'The passkey could not be used. Try again, or use another device or security key.';
// A 409 from a sign in or step up finish: another use of the same passkey finished first, or the
// server's clock went back. Starting again is all it takes.
export const USED_ELSEWHERE =
	'This passkey was used somewhere else at the same moment, or the server clock changed. Try again.';
export const TOOK_TOO_LONG = 'This passkey request took too long. Try again.';
export const NOT_ACCEPTED =
	'This passkey was not accepted. Try again with this passkey or another one, or sign in with your password if you have one.';
export const SUSPENDED = 'You cannot sign in with this account right now.';
export const TOO_MANY_OPEN =
	'Too many passkey requests are open on your account. Wait 5 minutes and try again.';

// The sentence for a failure of the browser's prompt, or null when the failure is not one.
export function promptMessage(failure: unknown): string | null {
	if (failure instanceof PasskeyUnsupported) return UNSUPPORTED;
	if (failure instanceof PasskeyCancelled) return CANCELLED;
	if (failure instanceof PasskeyDeviceError)
		return failure.kind === 'exists' ? ALREADY_ON_DEVICE : DEVICE_FAILED;
	return null;
}

// A passkey sign in, or a passkey step up: the start and finish answers of both.
export function signInMessage(failure: unknown): string {
	const prompt = promptMessage(failure);
	if (prompt) return failure instanceof PasskeyUnsupported ? UNSUPPORTED_SIGN_IN : prompt;
	if (!(failure instanceof ApiFailure)) return GENERIC;
	const wait = retryWait(failure);
	if (wait) return wait.words;
	switch (failure.code) {
		case 'invalid_credentials':
			return NOT_ACCEPTED;
		case 'forbidden':
			return SUSPENDED;
		case 'not_found':
			return TOOK_TOO_LONG;
		case 'conflict':
			return failure.extra?.limit === 'passkey_ceremonies' ? TOO_MANY_OPEN : USED_ELSEWHERE;
	}
	return errorMessage('login', failure, { minAge: 0, mode: 'open' });
}

// Passkey sign up (DECISIONS Revision 26, the paragraph for this screen).
export const SIGNUP_EXPIRED =
	"This sign up took too long and was not saved. Your device may now offer a passkey for this site that does not work; you can delete it in your device's passkey settings. Try again to sign up.";
export const LEFTOVER_PASSKEY =
	"Your device may now offer a passkey for this site that does not work; you can delete it in your device's passkey settings.";
export const SIGNUP_UNCONFIRMED =
	'We could not confirm your account, and it may already exist. Sign in with the passkey you just made to finish.';
export const NOT_DISCOVERABLE_SIGNUP =
	'This passkey cannot sign you in without a username, so it was not saved. Use a passkey that your device or password manager keeps, or sign up with a password.';
export const SETTLE_REFUSED =
	'That passkey was not accepted. Your new account may still exist: sign in with the passkey you just made to finish.';
export const SETTLE_OTHER_ACCOUNT =
	'That passkey belongs to another account, and you are now signed in to it. Your new account may still exist: sign in with the passkey you just made to finish.';
// A sign up from this browser that may have made an account (pending.ts).
export const PENDING_NOTICE =
	'A sign up from this browser may have made an account that was never confirmed. Sign in with the passkey you made then to finish it.';
// Shown with a kit completed after a lost reply, in place of the codes.
export const CODES_LOST =
	'The recovery codes made with your account were lost with the reply and cannot be shown. Once you have saved this kit, make new ones in Security settings, where you go next.';

// A refusal of the sign up start or finish. `afterPasskey`: the finish was refused after the
// browser made a passkey, which no account holds.
export function signupMessage(
	failure: unknown,
	meta: Pick<Meta, 'min_age' | 'signup_mode'>,
	afterPasskey: boolean
): string {
	const prompt = promptMessage(failure);
	if (prompt) return failure instanceof PasskeyUnsupported ? UNSUPPORTED_SIGN_UP : prompt;
	if (failure instanceof ApiFailure && failure.extra?.reason === 'not_discoverable')
		return NOT_DISCOVERABLE_SIGNUP;
	const text =
		failure instanceof ApiFailure && failure.code === 'username_taken' && afterPasskey
			? 'That username was taken while you were signing up. Choose another.'
			: failure instanceof ApiFailure && failure.code === 'validation_failed' && afterPasskey
				? 'The passkey or your details were not accepted. Reload the page if the terms changed, and try again.'
				: errorMessage('signup', failure, { minAge: meta.min_age, mode: meta.signup_mode });
	const refused = failure instanceof ApiFailure && failure.status >= 400 && failure.status < 500;
	return afterPasskey && refused && failure.code !== 'rate_limited'
		? `${text} ${LEFTOVER_PASSKEY}`
		: text;
}

// Recovery (POST /auth/recover).
export function recoverMessage(failure: unknown): string {
	if (!(failure instanceof ApiFailure)) return GENERIC;
	const wait = retryWait(failure);
	if (wait) return wait.words;
	switch (failure.code) {
		case 'invalid_credentials':
			return 'Wrong username or recovery code, or the code was used already.';
		case 'forbidden':
			return SUSPENDED;
		case 'validation_failed':
			return 'Enter the 12 characters of a recovery code, and a new password of 12 to 128 characters. Letters outside the basic Latin alphabet and emoji count as more than one.';
	}
	return errorMessage('login', failure, { minAge: 0, mode: 'open' });
}
