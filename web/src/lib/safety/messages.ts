// What the safety, privacy and legal screens say for a failure: the screen's own sentence for a
// code it knows, else the shared sentences of the account screens (a wait for a 429, the outage
// and the server's failure). It imports no module of the signed in screens, so a page outside
// them loads no more code than it uses. The server's own message is never shown.

import { ApiFailure } from '#lib/api/client.ts';
import { errorMessage, retryWait } from '#lib/auth/errors.ts';
import { MENU_TEXT, NOTICE_TEXT, PRIVACY_TEXT, REPORT_TEXT } from './sentences.ts';

export type Specific = Record<string, string>;

export const REPORT_FAILURES: Specific = { not_found: REPORT_TEXT.gone };
export const NOTICE_FAILURES: Specific = { validation_failed: NOTICE_TEXT.rejected };
export const REQUEST_FAILURES: Specific = { not_found: PRIVACY_TEXT.gone };
export const RELATION_FAILURES: Specific = { not_found: MENU_TEXT.gone };

// The sentence of a request that never reached the server while the browser has no connection
// (the same words as the feed screens').
const OFFLINE = 'You are offline. Check your connection and try again.';

export function safetyMessage(specific: Specific, failure: unknown): string {
	if (failure instanceof ApiFailure) {
		if (failure.status === 0 && globalThis.navigator?.onLine === false) return OFFLINE;
		if (failure.status !== 0 && !retryWait(failure)) {
			const own = specific[failure.code];
			if (own) return own;
		}
	}
	// The shared table of the account screens, which holds the wait of a 429 and the outage.
	return errorMessage('me', failure, { minAge: 0, mode: 'open' });
}
