// Step up (DESIGN 4.4.3): the password in the request, or a passkey assertion on this session
// within 10 minutes. The page offers what the user can use, and after a passkey step up it sends
// the next changes with no password while the window lasts. The server stays the judge: a 403
// step_up_required asks again.

import type { Me } from '#lib/api/types.ts';
import { passkeyStepUp } from '../../../(auth)/passkey/ceremonies.ts';
import type { WebAuthnHost } from '../../../(auth)/passkey/webauthn.ts';

export type StepUpOffer = { password: boolean; passkey: boolean };

export function stepUpOffer(
	me: Pick<Me, 'has_password'>,
	passkeys: number,
	supported: boolean
): StepUpOffer {
	return { password: me.has_password, passkey: passkeys > 0 && supported };
}

// Under the server's 10 minutes, by the time a request takes to arrive and a clock that drifts.
export const STEP_UP_WINDOW_MS = 9 * 60_000;

// When this page last finished a passkey step up, on the monotonic clock.
let steppedUpAt = -Infinity;

export function markSteppedUp(now: number = performance.now()): void {
	steppedUpAt = now;
}

// A removal ends every session's step up, the caller's too (DECISIONS Revision 26).
export function clearSteppedUp(): void {
	steppedUpAt = -Infinity;
}

export function steppedUpRecently(now: number = performance.now()): boolean {
	return now - steppedUpAt < STEP_UP_WINDOW_MS;
}

// `now`, for tests: the time the step up counts from.
export async function stepUpWithPasskey(win?: WebAuthnHost, now?: number): Promise<void> {
	await passkeyStepUp(win);
	markSteppedUp(now ?? performance.now());
}
