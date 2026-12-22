// Share profile: the device's share sheet where the browser has one, else the link goes to the
// clipboard. The outcome says which happened, so the page can confirm a copy in words; a sheet the
// user closed is not a failure and says nothing.
export type ShareOutcome = 'shared' | 'copied' | 'cancelled' | 'failed';

type Sharer = {
	share?: (data: { url: string }) => Promise<void>;
	clipboard?: { writeText: (text: string) => Promise<void> };
};

export async function shareLink(url: string, nav: Sharer): Promise<ShareOutcome> {
	if (typeof nav.share === 'function') {
		try {
			await nav.share({ url });
			return 'shared';
		} catch (e) {
			if (e instanceof DOMException && e.name === 'AbortError') return 'cancelled';
			// Any other refusal of the sheet falls back to the copy below.
		}
	}
	try {
		if (!nav.clipboard) return 'failed';
		await nav.clipboard.writeText(url);
		return 'copied';
	} catch {
		return 'failed';
	}
}

export const SHARE_WORDS: Record<ShareOutcome, string> = {
	shared: '',
	cancelled: '',
	copied: 'Link copied.',
	failed: 'The link could not be shared.'
};
