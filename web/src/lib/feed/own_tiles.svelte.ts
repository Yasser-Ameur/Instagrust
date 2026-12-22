// The author's own processing and failed posts on their own profile (DESIGN 6.5), from the first
// grid page, shown as the first cells of the same grid as the published posts. `slots` holds the
// ids of those lead cells in order: a post that publishes keeps its cell, now holding its post, so
// nothing on screen moves; a new unpublished post takes the first cell; one gone from both lists
// leaves.
//
// Lists are applied in the order they were sent, whichever reader asked: one that answers after a
// list sent later was applied is dropped.
//
// Each post is deleted once at a time; several posts may be deleted at once. A deleted post stays
// away from every list sent before its delete finished, which may still name it; once a list sent
// after the delete omits it, it is forgotten.
import { SvelteSet } from 'svelte/reactivity';
import { ApiFailure } from '#lib/api/client.ts';
import type { PostView } from '#lib/api/types.ts';
import { mark } from './unpublished.ts';

export type Lead = { post: PostView; tile: boolean };

// An ask for a waiting tile's post that has not answered by then is aborted.
export const ASK_ABORT_MS = 60_000;

export class OwnTiles {
	posts: PostView[] = $state.raw([]);
	slots: string[] = $state.raw([]);
	// The published posts held in a lead cell, which the rest of the grid leaves out.
	held: PostView[] = $state.raw([]);
	// Tiles that left the list and wait for their post (`askWaiting`); they stay tiles till then.
	private waiting: string[] = [];
	// The GET of each waiting tile's post in flight.
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- never rendered
	private asking = new Map<string, Promise<void>>();
	// No new ask before this time (ms): the end of the last 429's Retry-After.
	private notBefore = -Infinity;
	// The posts whose DELETE runs.
	readonly deleting = new SvelteSet<string>();
	// Deleted posts and the mark their delete finished at.
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- read only inside receive, never rendered
	private gone = new Map<string, number>();
	// The mark of the newest list applied: a list sent before it, from any reader, is older news.
	private applied = 0;

	constructor(posts: PostView[] = []) {
		this.posts = posts;
		this.slots = posts.map((p) => p.id);
	}

	// A first page's list, sent at mark `sent`, with the page's published posts `items`. A tile that
	// left the list without its post in `items` (it published beyond the first page, or went) waits
	// for its post, keeping its cell (`askWaiting`).
	receive(list: PostView[], sent: number, items: PostView[]): void {
		if (sent < this.applied) return;
		this.applied = sent;
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- a local lookup, never rendered
		const named = new Set(list.map((p) => p.id));
		for (const [id, at] of this.gone) if (sent > at && !named.has(id)) this.gone.delete(id);
		const posts = list.filter((p) => !this.gone.has(p.id));
		const ids = posts.map((p) => p.id);
		const fresh = ids.filter((id) => !this.slots.includes(id));
		const held: PostView[] = [];
		const waiting: PostView[] = [];
		for (const id of this.slots.filter((s) => !ids.includes(s))) {
			const post = items.find((p) => p.id === id) ?? this.held.find((p) => p.id === id);
			const tile = this.posts.find((p) => p.id === id);
			if (post) held.push(post);
			else if (tile) waiting.push(tile);
		}
		const left = [...held, ...waiting].map((p) => p.id);
		this.slots = [...fresh, ...this.slots.filter((id) => ids.includes(id) || left.includes(id))];
		this.held = held;
		this.posts = [...posts, ...waiting];
		this.waiting = waiting.map((p) => p.id);
	}

	// Asks `get` for the post of each waiting tile, one request at a time per tile whoever asks. A
	// post that answers takes its tile's cell (`published` hears it) or, gone (404) or not
	// published, lets the cell go, however late it answers. Any other failure keeps the tile
	// waiting, to be asked for again, and is passed on once every request settled: a 429 first, so
	// the watch waits its Retry-After. A 429 also keeps every new ask away until its Retry-After
	// has passed, whenever it lands; an ask unanswered after ASK_ABORT_MS is aborted.
	async askWaiting(
		get: (id: string, signal: AbortSignal) => Promise<PostView>,
		published: () => void
	): Promise<void> {
		const asks: Promise<void>[] = [];
		for (const id of this.waiting) {
			let ask = this.asking.get(id);
			if (!ask) {
				if (Date.now() < this.notBefore) continue;
				const abort = new AbortController();
				const timer = setTimeout(() => abort.abort(), ASK_ABORT_MS);
				ask = get(id, abort.signal)
					.then(
						(post) => {
							this.hold(id, post);
							if (post.state === 'published') published();
						},
						(e) => {
							if (e instanceof ApiFailure && e.status === 429)
								this.notBefore = Math.max(this.notBefore, Date.now() + (e.retryAfter ?? 0) * 1000);
							if (!(e instanceof ApiFailure && e.status === 404)) throw e;
							this.hold(id, null);
						}
					)
					.finally(() => {
						clearTimeout(timer);
						this.asking.delete(id);
					});
				this.asking.set(id, ask);
			}
			asks.push(ask);
		}
		const failures = (await Promise.allSettled(asks)).flatMap((r) =>
			r.status === 'rejected' ? [r.reason as unknown] : []
		);
		if (failures.length > 0)
			throw failures.find((e) => e instanceof ApiFailure && e.status === 429) ?? failures[0];
	}

	// The post a tile that left the list became: published, it takes the tile's cell; otherwise
	// (gone, or answered null) the cell goes.
	private hold(id: string, post: PostView | null): void {
		if (!this.waiting.includes(id)) return;
		this.waiting = this.waiting.filter((w) => w !== id);
		this.posts = this.posts.filter((p) => p.id !== id);
		if (post?.state === 'published') this.held = [...this.held, post];
		else this.slots = this.slots.filter((s) => s !== id);
	}

	// The first cells: an unpublished post as a tile, a published one as its post.
	lead(): Lead[] {
		const cells: Lead[] = [];
		for (const id of this.slots) {
			const tile = this.posts.find((p) => p.id === id);
			const post = tile ?? this.held.find((p) => p.id === id);
			if (post) cells.push({ post, tile: tile !== undefined });
		}
		return cells;
	}

	// Whether the watch has anything to ask about: a processing tile, or a tile waiting for its post.
	pending(): boolean {
		return this.waiting.length > 0 || this.posts.some((p) => p.state === 'processing');
	}

	// Deletes a post with `del` (a 404 counts as deleted there): true once it is gone, false when a
	// delete of it already runs; a failure is thrown and the tile stays.
	async remove(id: string, del: (id: string) => Promise<void>): Promise<boolean> {
		if (this.deleting.has(id)) return false;
		this.deleting.add(id);
		try {
			await del(id);
			this.gone.set(id, mark());
			this.posts = this.posts.filter((p) => p.id !== id);
			this.slots = this.slots.filter((s) => s !== id);
			this.held = this.held.filter((p) => p.id !== id);
			return true;
		} finally {
			this.deleting.delete(id);
		}
	}
}
