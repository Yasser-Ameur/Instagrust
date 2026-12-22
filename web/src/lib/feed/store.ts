// A feed held in memory, page by page, with the server's keyset cursors (DESIGN 4.4.2, 4.7.1).
//
// The window keeps at most `maxPosts` posts (MAX_POSTS by default). Each page remembers the cursor
// it was fetched with, so a page dropped at one end of the window can be fetched again later:
// loading on past the bound drops the oldest pages above, whose cursors are kept to load them back
// (loadEarlier), and loading them back drops pages at the far end, whose cursor becomes the next
// one again. Memory therefore holds at most `maxPosts` posts and a list of cursors.
//
// One request runs at a time. Posts are keyed by id, and a post already in the window is dropped
// from a later page; a page left with no post is not kept. Loading stops, as at the end of the
// feed, when the server sends back the cursor it was given or three pages in a row bring nothing
// new, so a server that stops making progress cannot keep the page loading forever. A failed load
// retries with back off and a 429 waits for its Retry-After, both within the same retry cap. abort()
// stops everything for a navigation away; the posts stay for the way back. Nothing is written to
// any storage: the feed lives in this object only.

import { ApiFailure } from '#lib/api/client.ts';
import type { FeedPage, PostView } from '#lib/api/types.ts';

export type FetchFeed = (cursor: string | null, signal: AbortSignal) => Promise<FeedPage>;
// Runs fn after ms and returns a function that cancels it.
export type Timer = (fn: () => void, ms: number) => () => void;
export type FeedEntry = { post: PostView; requestId: string; position: number };
export type FeedStatus = 'idle' | 'loading' | 'error' | 'waiting';
export type FeedSnapshot = {
	entries: FeedEntry[];
	status: FeedStatus;
	failure: ApiFailure | null;
	// When the automatic retry runs, in the clock of `now`; null when none is scheduled.
	retryAt: number | null;
	loaded: boolean;
	ended: boolean;
	hasEarlier: boolean;
	hasFresh: boolean;
};
// The first post on screen and its distance from the top of the viewport.
export type ScrollAnchor = { id: string; offset: number };
// Where the page's window of entries is to start on the way back, a few entries above the one on
// screen, and its distance below the list's first entry when the reader left: the way back renders
// that window first, below a spacer of that height, and fills in the rest a step per frame. `tops`
// holds each entry's distance below the first one, so the steps above take their height from it
// without measuring the page.
export type KeptWindow = { id: string; offset: number; tops?: ReadonlyMap<string, number> };
export type FeedOptions = {
	fetchPage: FetchFeed;
	maxPosts?: number;
	maxAutoRetries?: number;
	timer?: Timer;
	now?: () => number;
	random?: () => number;
};

export const MAX_POSTS = 100;
const DEFAULT_RETRIES = 4;
const BACKOFF_BASE_MS = 1000;
const BACKOFF_MAX_MS = 30_000;
const DEFAULT_WAIT_S = 10;
const MAX_EMPTY_RUN = 3;

type Page = { cursor: string | null; entries: FeedEntry[] };
type Op = 'more' | 'earlier';

export const defaultTimer: Timer = (fn, ms) => {
	const id = setTimeout(fn, ms);
	return () => clearTimeout(id);
};

function transient(failure: ApiFailure): boolean {
	return failure.code === 'unavailable' || failure.code === 'internal' || failure.status >= 500;
}

// Thrown by a fetcher when the server changed what the feed is (a mode it no longer serves, a
// snapshot that expired): the feed starts again, from `page` when the server already sent the new
// first page, so no page of the old feed stays beside the new one.
export class FeedRestart extends Error {
	constructor(readonly page: FeedPage | null = null) {
		super('the feed starts again');
	}
}

function toFailure(e: unknown): ApiFailure {
	return e instanceof ApiFailure ? e : new ApiFailure('internal', 0, String(e));
}

export class FeedStore {
	private readonly fetchPage: FetchFeed;
	private readonly maxPosts: number;
	private readonly maxAutoRetries: number;
	private readonly timer: Timer;
	private readonly now: () => number;
	private readonly random: () => number;

	private pages: Page[] = [];
	private before: (string | null)[] = [];
	private next: string | null = null;
	private ended = false;
	private loaded = false;
	private fresh: FeedPage | null = null;
	private status: FeedStatus = 'idle';
	private failure: ApiFailure | null = null;
	private retryAt: number | null = null;
	private attempts = 0;
	private emptyRun = 0;
	private failedOp: Op = 'more';
	private cancelRetry: () => void = () => {};
	private controller: AbortController | null = null;
	private anchor: ScrollAnchor | null = null;
	private window: KeptWindow | null = null;
	private listeners = new Set<(s: FeedSnapshot) => void>();

	snapshot: FeedSnapshot;

	constructor(opts: FeedOptions) {
		this.fetchPage = opts.fetchPage;
		this.maxPosts = opts.maxPosts ?? MAX_POSTS;
		this.maxAutoRetries = opts.maxAutoRetries ?? DEFAULT_RETRIES;
		this.timer = opts.timer ?? defaultTimer;
		this.now = opts.now ?? Date.now;
		this.random = opts.random ?? Math.random;
		this.snapshot = this.build();
	}

	subscribe(fn: (s: FeedSnapshot) => void): () => void {
		this.listeners.add(fn);
		fn(this.snapshot);
		return () => this.listeners.delete(fn);
	}

	private build(): FeedSnapshot {
		return {
			entries: this.pages.flatMap((p) => p.entries),
			status: this.status,
			failure: this.failure,
			retryAt: this.retryAt,
			loaded: this.loaded,
			ended: this.ended,
			hasEarlier: this.before.length > 0,
			hasFresh: this.fresh !== null
		};
	}

	private emit(): void {
		this.snapshot = this.build();
		for (const fn of this.listeners) fn(this.snapshot);
	}

	private count(): number {
		return this.pages.reduce((n, p) => n + p.entries.length, 0);
	}

	// The page's posts that are not in the window yet, each once, with their slot in the page.
	private entriesOf(page: FeedPage): FeedEntry[] {
		const seen = new Set(this.pages.flatMap((p) => p.entries.map((e) => e.post.id)));
		const entries: FeedEntry[] = [];
		const items = Array.isArray(page.items) ? page.items : [];
		items.forEach((post, position) => {
			if (typeof post?.id !== 'string' || seen.has(post.id)) return;
			seen.add(post.id);
			entries.push({ post, requestId: page.request_id, position });
		});
		return entries;
	}

	// Runs one request, unless one is already running. Returns null when it did not run, was
	// aborted, or failed (the failure is then in the snapshot).
	private async request(cursor: string | null, op: Op | null): Promise<FeedPage | null> {
		if (this.controller) return null;
		const controller = new AbortController();
		this.controller = controller;
		this.cancelRetry();
		this.retryAt = null;
		if (op) {
			this.status = 'loading';
			this.emit();
		}
		try {
			const page = await this.fetchPage(cursor, controller.signal);
			if (controller.signal.aborted) return null;
			this.controller = null;
			this.attempts = 0;
			this.failure = null;
			this.status = 'idle';
			return page;
		} catch (e) {
			if (controller.signal.aborted) return null;
			this.controller = null;
			if (e instanceof FeedRestart) this.restart(e.page);
			else if (op) this.failed(toFailure(e), op);
			return null;
		}
	}

	private restart(page: FeedPage | null): void {
		this.reset();
		if (!page) {
			void this.loadMore();
			return;
		}
		this.pages = [{ cursor: null, entries: this.entriesOf(page) }];
		this.next = typeof page.next_cursor === 'string' ? page.next_cursor : null;
		this.ended = this.next === null;
		this.loaded = true;
		this.emit();
	}

	private failed(failure: ApiFailure, op: Op): void {
		this.failure = failure;
		this.failedOp = op;
		this.attempts++;
		const limited = failure.code === 'rate_limited';
		let delay: number | null = null;
		if (this.attempts > this.maxAutoRetries) {
			// The cap is reached: the user retries by hand.
		} else if (limited) {
			const seconds =
				failure.retryAfter !== null && failure.retryAfter > 0 ? failure.retryAfter : DEFAULT_WAIT_S;
			delay = seconds * 1000;
		} else if (transient(failure)) {
			const base = Math.min(BACKOFF_MAX_MS, BACKOFF_BASE_MS * 2 ** (this.attempts - 1));
			delay = Math.round(base * (0.75 + 0.25 * this.random()));
		}
		this.status = limited && delay !== null ? 'waiting' : 'error';
		if (delay !== null) {
			this.retryAt = this.now() + delay;
			this.cancelRetry = this.timer(() => {
				this.retryAt = null;
				void (op === 'more' ? this.loadMore() : this.loadEarlier());
			}, delay);
		}
		this.emit();
	}

	// The next page below the window, or the first page of an empty window.
	async loadMore(): Promise<void> {
		if (this.ended || this.controller) return;
		const cursor = this.next;
		const page = await this.request(cursor, 'more');
		if (!page) return;
		const entries = this.entriesOf(page);
		if (entries.length > 0) {
			this.pages.push({ cursor, entries });
			this.emptyRun = 0;
		} else {
			this.emptyRun++;
		}
		this.next = typeof page.next_cursor === 'string' ? page.next_cursor : null;
		const stalled = (cursor !== null && this.next === cursor) || this.emptyRun >= MAX_EMPTY_RUN;
		this.ended = this.next === null || stalled;
		this.loaded = true;
		while (this.count() > this.maxPosts && this.pages.length > 1) {
			this.before.push(this.pages.shift()!.cursor);
		}
		this.emit();
	}

	// Loads back the page above the window that the bound dropped.
	async loadEarlier(): Promise<void> {
		if (this.before.length === 0 || this.controller) return;
		const cursor = this.before[this.before.length - 1];
		const page = await this.request(cursor, 'earlier');
		if (!page) return;
		this.before.pop();
		const entries = this.entriesOf(page);
		if (entries.length > 0) this.pages.unshift({ cursor, entries });
		this.trimEnd();
		this.emit();
	}

	private trimEnd(): void {
		while (this.count() > this.maxPosts && this.pages.length > 1) {
			this.next = this.pages.pop()!.cursor;
			this.ended = false;
		}
	}

	// Looks for posts newer than the window's first one and prepends them; returns how many. When
	// the first page shares no post with the window, the newer posts do not join up with it, so
	// they are kept apart for showFresh instead. Nothing happens while the top of the feed is out
	// of the window (loadEarlier reaches it), a request runs, or a failure or a wait is on screen.
	// A failure here stays silent.
	async refresh(): Promise<number> {
		if (this.controller || this.status === 'error' || this.status === 'waiting') return 0;
		if (!this.loaded) {
			await this.loadMore();
			return this.count();
		}
		if (this.before.length > 0) return 0;
		const page = await this.request(null, null);
		if (!page) return 0;
		const items = Array.isArray(page.items) ? page.items : [];
		const known = new Set(this.pages.flatMap((p) => p.entries.map((e) => e.post.id)));
		const overlap = items.findIndex((p) => known.has(p?.id));
		if (overlap === -1 && this.count() === 0) {
			// An empty window has nothing to keep apart from: the page simply becomes the feed.
			this.pages = [{ cursor: null, entries: this.entriesOf(page) }];
			this.next = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			this.ended = this.next === null;
			this.emit();
			return this.count();
		}
		if (overlap === -1) {
			if (items.length > 0) this.fresh = page;
			this.emit();
			return items.length;
		}
		const entries = this.entriesOf({ ...page, items: items.slice(0, overlap) });
		if (entries.length > 0) {
			// The first page is cut in two so that each part can be fetched again from its own cursor
			// once the bound drops it: the newer posts with the posts this page repeats, from the top of
			// the feed, and the rest of the old first page, from the cursor this page ends on. A second
			// page from the top of the feed would load the newest posts twice and lose the rest.
			const repeated = new Set(items.map((p) => p?.id));
			const [first, ...rest] = this.pages;
			const head = [...entries, ...first.entries.filter((e) => repeated.has(e.post.id))];
			const tail = first.entries.filter((e) => !repeated.has(e.post.id));
			const after = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			this.pages = [
				{ cursor: null, entries: head },
				...(tail.length > 0 ? [{ cursor: after, entries: tail }] : []),
				...rest
			];
			this.trimEnd();
		}
		this.emit();
		return entries.length;
	}

	// The reader asked for the newest posts (Home tapped again, Refresh): one request ends with the
	// newest post first. Newer posts that join up with the window are prepended, as refresh does;
	// when they do not (a page or more of them), or the top of the feed is out of the window, the
	// first page replaces the window, which goes on from there by the usual rules. Returns how many
	// posts were prepended and whether the window was replaced.
	async latest(): Promise<{ added: number; replaced: boolean }> {
		if (this.before.length === 0) {
			const added = await this.refresh();
			if (!this.fresh) return { added, replaced: false };
		} else {
			if (this.controller || this.status === 'error' || this.status === 'waiting') {
				return { added: 0, replaced: false };
			}
			const page = await this.request(null, null);
			if (!page) return { added: 0, replaced: false };
			this.fresh = page;
		}
		this.showFresh();
		return { added: 0, replaced: true };
	}

	// Replaces the window with the newer posts refresh kept apart.
	showFresh(): void {
		const page = this.fresh;
		if (!page) return;
		this.abort();
		this.fresh = null;
		this.pages = [];
		this.before = [];
		this.pages.push({ cursor: null, entries: this.entriesOf(page) });
		this.next = typeof page.next_cursor === 'string' ? page.next_cursor : null;
		this.ended = this.next === null;
		this.emit();
	}

	// The user's retry after a failure: whichever load failed runs again now.
	async retry(): Promise<void> {
		this.cancelRetry();
		this.retryAt = null;
		this.attempts = 0;
		await (this.failedOp === 'more' ? this.loadMore() : this.loadEarlier());
	}

	// Empties the feed for a new start, as a change of feed mode needs: no page, cursor, failure or
	// kept place of the old feed is left, and an answer still on its way is dropped.
	reset(): void {
		this.controller?.abort();
		this.controller = null;
		this.cancelRetry();
		this.cancelRetry = () => {};
		this.pages = [];
		this.before = [];
		this.next = null;
		this.ended = false;
		this.loaded = false;
		this.fresh = null;
		this.status = 'idle';
		this.failure = null;
		this.retryAt = null;
		this.attempts = 0;
		this.emptyRun = 0;
		this.failedOp = 'more';
		this.anchor = null;
		this.window = null;
		this.emit();
	}

	// Stops the request in flight and any scheduled retry, for a navigation away.
	abort(): void {
		this.controller?.abort();
		this.controller = null;
		this.cancelRetry();
		this.cancelRetry = () => {};
		this.retryAt = null;
		if (this.status === 'loading' || this.status === 'waiting') this.status = 'idle';
		this.emit();
	}

	saveScroll(anchor: ScrollAnchor | null): void {
		this.anchor = anchor;
	}

	takeScroll(): ScrollAnchor | null {
		const anchor = this.anchor;
		this.anchor = null;
		return anchor;
	}

	saveWindow(window: KeptWindow | null): void {
		this.window = window;
	}

	takeWindow(): KeptWindow | null {
		const window = this.window;
		this.window = null;
		return window;
	}
}

// What the feed's live region says when posts arrive: at most one sentence per gap, the posts of
// the loads in between added up, so a fast scroll does not talk over itself.
export function createAnnouncer(now: () => number, minGapMs = 10_000) {
	let pending = 0;
	let last = -Infinity;
	const words = (n: number) => `${n} more ${n === 1 ? 'post' : 'posts'} loaded.`;
	return {
		loaded(n: number): string | null {
			pending += n;
			if (pending === 0 || now() - last < minGapMs) return null;
			last = now();
			const said = words(pending);
			pending = 0;
			return said;
		},
		flush(): string | null {
			if (pending === 0) return null;
			last = now();
			const said = words(pending);
			pending = 0;
			return said;
		}
	};
}
