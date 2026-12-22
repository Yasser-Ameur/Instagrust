// The share button's flow (DESIGN 4.4.3: POST /posts/{post_id}/share).
//
// The Web Share API opens the device's share sheet where the browser has it; a sheet the user
// closes records nothing. Without it, or when the browser refuses the sheet, the link is copied to
// the clipboard. Either way, once the link went out, the share is recorded once, carrying the feed
// page's request id or null; the record is not waited for, and one that fails changes nothing for
// the user. When the link cannot be copied either, the caller shows it to be copied by hand, and
// nothing is recorded, as no one can tell whether it was. A tap while a share runs does nothing.

import { api } from '#lib/api/client.ts';
import { requestIdOf } from './like.ts';

export type ShareNavigator = {
	share?: (data: ShareData) => Promise<void>;
	clipboard?: { writeText(text: string): Promise<void> };
};

export type ShareOutcome = 'shared' | 'copied' | 'cancelled' | 'manual' | 'busy';

let running = false;

export async function sharePost(
	postId: string,
	requestId: string | null | undefined,
	url: string,
	nav: ShareNavigator = navigator
): Promise<ShareOutcome> {
	if (running) return 'busy';
	running = true;
	try {
		const outcome = await shareOut(url, nav);
		if (outcome === 'shared' || outcome === 'copied') {
			void api('POST', `/posts/${encodeURIComponent(postId)}/share`, {
				request_id: requestIdOf(requestId)
			}).catch(() => {});
		}
		return outcome;
	} finally {
		running = false;
	}
}

async function shareOut(url: string, nav: ShareNavigator): Promise<ShareOutcome> {
	if (typeof nav.share === 'function') {
		try {
			await nav.share({ url });
			return 'shared';
		} catch (e) {
			if (e instanceof Error && e.name === 'AbortError') return 'cancelled';
		}
	}
	try {
		if (!nav.clipboard) return 'manual';
		await nav.clipboard.writeText(url);
		return 'copied';
	} catch {
		return 'manual';
	}
}
