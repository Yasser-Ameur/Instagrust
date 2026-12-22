// A profile's grid of posts (GET /users/{user_id}/posts?kind=grid). The profile left last is kept
// by kept_grid.ts.

import { api } from '#lib/api/client.ts';
import type { PostView, ProfilePage } from '#lib/api/types.ts';
import { gridPath, takeStart } from '#lib/start_data.ts';
import { FeedStore } from './store.ts';
import { mark } from './unpublished.ts';

// Grid pages hold 24 posts (GRID_PAGE of start_data.ts), a multiple of the three columns; the
// grid keeps at most 240.
export const GRID_MAX = 240;

// A profile's grid. `onUnpublished` hears the author's own processing and failed posts with each
// first page, with the mark the request was sent at (unpublished.ts mark) and the page's posts: the server sends them only
// on the author's first page, so another viewer's list is always empty. The page sets it as it
// mounts and clears it as it goes, so a kept grid speaks to the page that came back, never to one
// that is gone.
export class GridStore extends FeedStore {
	onUnpublished: ((posts: PostView[], sent: number, items: PostView[]) => void) | null = null;
	private firstFailure: unknown = null;

	// The failure of the last first page, once: the watch of processing posts reads it, since the
	// store keeps a refresh's failure silent.
	takeFailure(): unknown {
		const failure = this.firstFailure;
		this.firstFailure = null;
		return failure;
	}

	// Reads the first page for the author's tiles alone, beside whatever the grid has in flight,
	// and leaves the grid's posts as they are (set by gridFor). A failure is silent.
	readTiles: () => Promise<void> = async () => {};

	noteFailure(failure: unknown): void {
		this.firstFailure = failure;
	}
}

export function gridFor(userId: string): GridStore {
	const store: GridStore = new GridStore({
		maxPosts: GRID_MAX,
		fetchPage: async (cursor, signal) => {
			// The first page may already be on its way, asked for as the app started.
			const path = gridPath(userId, cursor);
			const sent = mark();
			let p: ProfilePage;
			try {
				p =
					(await takeStart<ProfilePage>(path)) ??
					(await api<ProfilePage>('GET', path, undefined, { signal }));
			} catch (e) {
				if (cursor === null) store.noteFailure(e);
				throw e;
			}
			// A first page that answered: an earlier first page's failure is over.
			if (cursor === null) store.noteFailure(null);
			if (cursor === null)
				store.onUnpublished?.(Array.isArray(p.unpublished) ? p.unpublished : [], sent, p.items);
			return {
				items: p.items,
				next_cursor: p.next_cursor,
				request_id: '',
				mode: 'chronological'
			};
		}
	});
	store.readTiles = async () => {
		const sent = mark();
		try {
			const p = await api<ProfilePage>('GET', gridPath(userId, null));
			store.onUnpublished?.(Array.isArray(p.unpublished) ? p.unpublished : [], sent, p.items);
		} catch {
			// The watch of processing posts and the next visit read it again.
		}
	};
	return store;
}
