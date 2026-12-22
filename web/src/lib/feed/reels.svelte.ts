// The reels list (DESIGN 4.4.3: GET /feed/reels, ten at a time), page by page in one mode.
//
// The first page is asked for without a mode, so the server serves the stored default, and every
// later page names the mode it served. A switch drops the request on its way, the list and its
// cursor, and starts again in the chosen mode. The list also starts again, as popular, when the
// server refuses a ranked page (422: ranked turned off, on any page), which is said once through
// `onRefused`, and when it serves ranked where ranked is not allowed (a minor, ranked off by GET
// /meta): such a page is never shown and its cursor never sent. An expired ranked snapshot starts
// the list again from the fresh first page the server answered with. A first page that named
// ranked and came back as popular (200: the server could not rank it now) is shown as it is, and
// `onFallback` is told. Each reel keeps the request
// id of its page, for the reports and actions that name it. `generation` grows on every new start.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { FeedPage, PostView } from '#lib/api/types.ts';
import { snapshotExpired, type Mode } from './modes.ts';

export const REELS_PAGE = 10;
export type Reel = { post: PostView; requestId: string };
type Get = (path: string, signal: AbortSignal) => Promise<FeedPage>;

export function reelsPath(mode: Mode | null, cursor: string | null): string {
	const query = new URLSearchParams({ limit: String(REELS_PAGE) });
	if (mode) query.set('mode', mode);
	if (cursor) query.set('cursor', cursor);
	return `/feed/reels?${query}`;
}

export class ReelsFeed {
	items: Reel[] = $state.raw([]);
	ended = $state(false);
	loading = $state(false);
	failure: unknown = $state(null);
	// The mode the first page was served in, named by every later page.
	served: Mode | null = $state(null);
	// The mode asked for while no page was served yet; null asks for the server's default.
	want: Mode | null = $state(null);
	generation = $state(0);
	private cursor: string | null = null;
	private controller: AbortController | null = null;

	constructor(
		// Whether ranked may be served to this user now (modes.ts, rankedAllowed).
		private readonly allow: () => Promise<boolean>,
		private readonly onRefused: () => void = () => {},
		private readonly get: Get = (path, signal) => api<FeedPage>('GET', path, undefined, { signal }),
		private readonly onFallback: () => void = () => {}
	) {}

	// The mode shown: served, or asked for before the first page answers.
	get mode(): Mode | null {
		return this.served ?? this.want;
	}

	async more(): Promise<void> {
		if (this.loading || this.ended) return;
		this.loading = true;
		this.failure = null;
		const c = (this.controller = new AbortController());
		const mode = this.mode;
		const cursor = this.cursor;
		try {
			const page = await this.get(reelsPath(mode, cursor), c.signal);
			const served: Mode = page.mode === 'ranked' ? 'ranked' : 'popular';
			// A named mode is served as named, except that a first page asked ranked may come back as
			// popular; any other answer is broken, shown as a failure.
			const fellBack = cursor === null && mode === 'ranked' && served === 'popular';
			if (mode !== null && served !== mode && !fellBack)
				throw new ApiFailure('internal', 0, `asked for ${mode}, served ${page.mode}`);
			const allowed = served !== 'ranked' || (await this.allow());
			// A switch while this page was on its way: the page belongs to the old list.
			if (c.signal.aborted) return;
			if (!allowed) return this.start('popular');
			if (snapshotExpired(cursor, page)) this.clear();
			if (fellBack && this.served === null) this.onFallback();
			this.served ??= served;
			// eslint-disable-next-line svelte/prefer-svelte-reactivity -- a local lookup, never rendered
			const known = new Set(this.items.map((r) => r.post.id));
			const items = Array.isArray(page.items) ? page.items : [];
			const fresh = items.filter((p) => typeof p?.id === 'string' && !known.has(p.id));
			this.items = [...this.items, ...fresh.map((post) => ({ post, requestId: page.request_id }))];
			this.cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			// A page that brings nothing new ends the list, so a server repeating itself costs one
			// request.
			this.ended = this.cursor === null || fresh.length === 0;
		} catch (e) {
			if (c.signal.aborted) return;
			if (mode === 'ranked' && e instanceof ApiFailure && e.status === 422) {
				this.onRefused();
				return this.start('popular');
			}
			this.failure = e;
		} finally {
			if (this.controller === c) {
				this.controller = null;
				this.loading = false;
			}
		}
	}

	// Empties the list and starts it again in `mode`.
	switchTo(mode: Mode): void {
		this.start(mode);
	}

	abort(): void {
		this.controller?.abort();
		this.controller = null;
		this.loading = false;
	}

	private clear(): void {
		this.items = [];
		this.cursor = null;
		this.ended = false;
		this.generation++;
	}

	private start(mode: Mode): void {
		this.abort();
		this.clear();
		this.failure = null;
		this.want = mode;
		this.served = null;
		void this.more();
	}
}
