// The own profile entry of a browser whose session is unconfirmed (signed in, server out of
// reach; session.svelte.ts). It is shown unavailable, with this reason, and a tap asks GET /me
// again: the profile opens once the answer names the account, and otherwise the retry message is
// said again in the shell's live region.
import type { Me } from '#lib/api/types.ts';
import { profileHref } from '#lib/feed/links.ts';
import { feedMessage } from '#lib/feed/messages.ts';

export const PROFILE_UNAVAILABLE = 'Your profile opens once the server can be reached.';

export type LiveRegion = { say(text: string): void; clear(): void };

export async function openOwnProfile(deps: {
	refresh: () => Promise<Me | null>;
	go: (href: string) => Promise<void>;
	live: LiveRegion;
}): Promise<void> {
	let known: Me | null;
	try {
		known = await deps.refresh();
	} catch (e) {
		deps.live.say(feedMessage('profile', e));
		return;
	}
	// The server answered: words of an earlier failed tap are no longer true.
	deps.live.clear();
	// A 401 (null) ends the session; the signed in pages then send the user to sign in.
	const href = known ? profileHref(known.user.username) : null;
	if (href) await deps.go(href);
}

// A live region that says `text` again even when it already holds it: the region is emptied first
// and filled ANNOUNCE_GAP_MS later, so assistive technology hears a change. Words still due are
// dropped by the next say and by clear, which also empties the region.
export const ANNOUNCE_GAP_MS = 100;

export function announcer(set: (text: string) => void): LiveRegion {
	let timer: ReturnType<typeof setTimeout> | undefined;
	const clear = () => {
		clearTimeout(timer);
		timer = undefined;
		set('');
	};
	return {
		say(text) {
			clear();
			timer = setTimeout(() => {
				timer = undefined;
				set(text);
			}, ANNOUNCE_GAP_MS);
		},
		clear
	};
}
