// What the feed, profile, post, search and notification screens say for a failure. Every sentence
// comes from the tables below, keyed by the server's error code; the server's own message is
// never shown. The sentences every screen shares are those of the account screens.

import { ApiFailure } from '#lib/api/client.ts';
import { errorMessage, retryWait } from '#lib/auth/errors.ts';

export type Screen = 'feed' | 'profile' | 'post' | 'follow' | 'search' | 'notifications' | 'list';

const SPECIFIC: Partial<Record<Screen, Record<string, string>>> = {
	follow: { not_found: 'You cannot follow this user right now.' },
	search: { validation_failed: 'Usernames are at most 30 characters.' }
};

const FOLLOW_CAPS: Record<string, string> = {
	followees: 'You follow 7,500 people, the most this app allows. Unfollow someone and try again.',
	follow_requests:
		'You have 1,000 follow requests waiting, the most this app allows. Withdraw one and try again.'
};

// A request that never reached the server (status 0) while the browser says it has no connection.
export const OFFLINE_RETRY = 'You are offline. Check your connection and try again.';

export function feedMessage(screen: Screen, failure: unknown): string {
	if (failure instanceof ApiFailure) {
		if (failure.status === 0 && globalThis.navigator?.onLine === false) return OFFLINE_RETRY;
		const wait = retryWait(failure);
		if (wait) return wait.words;
		const specific = SPECIFIC[screen]?.[failure.code];
		if (specific) return specific;
		// A follow past a cap of DESIGN 4.12 says which cap (DECISIONS Revision 41).
		if (screen === 'follow' && failure.code === 'conflict') {
			const cap = FOLLOW_CAPS[String(failure.extra?.limit)];
			if (cap) return cap;
		}
	}
	// The shared table of the account screens; 'me' carries no screen specific words.
	return errorMessage('me', failure, { minAge: 0, mode: 'open' });
}
// The words that replace an image that did not load: a short note on the image, and a label for
// assistive technology that keeps the image's own text alternative.
export function unavailableImage(alt: string): { shown: string; label: string } | null {
	if (alt === '') return null;
	const shown = alt.startsWith('Video') ? 'Video unavailable' : 'Photo unavailable';
	const label = /^(Photo|Video)\b/.test(alt) ? `${alt} unavailable` : `${shown}: ${alt}`;
	return { shown, label };
}
