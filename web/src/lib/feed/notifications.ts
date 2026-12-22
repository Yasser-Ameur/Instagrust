// The notifications list (DESIGN 4.4.3: GET /notifications, POST /notifications/read), polled
// every 60 seconds and on window focus while the tab is visible. A hidden tab
// stops the timer and aborts the request in flight; showing it again polls at once. A poll that
// finds an unread notification marks everything up to the newest one read, once per id.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { Notification, Page } from '#lib/api/types.ts';
import { defaultTimer, type Timer } from './store.ts';
import { notificationsPath, takeStart } from '#lib/start_data.ts';

export type VisibilityDoc = {
	visibilityState: DocumentVisibilityState;
	addEventListener(type: 'visibilitychange', fn: () => void): void;
	removeEventListener(type: 'visibilitychange', fn: () => void): void;
};
export type FocusWindow = {
	addEventListener(type: 'focus', fn: () => void): void;
	removeEventListener(type: 'focus', fn: () => void): void;
};
export type PollOptions = {
	fetchPage(cursor: string | null, signal: AbortSignal): Promise<Page<Notification>>;
	markRead(upToId: string): Promise<void>;
	doc: VisibilityDoc;
	win: FocusWindow;
	timer?: Timer;
	now?: () => number;
	intervalMs?: number;
};
export type PollSnapshot = {
	items: Notification[];
	loaded: boolean;
	failure: ApiFailure | null;
	hasOlder: boolean;
	loadingOlder: boolean;
	// The list holds MAX_ITEMS: older pages are no longer offered.
	full: boolean;
};

export const POLL_INTERVAL_MS = 60_000;
// A focus right after the tab became visible (both fire on a tab switch) asks nothing more.
const FOCUS_GAP_MS = 5_000;
// At most this many notifications stay in memory; older ones leave first.
export const MAX_ITEMS = 500;

// Ids are decimal strings of 64 bit integers, so a longer string is a larger id.
export function compareIds(a: string, b: string): number {
	return a.length !== b.length ? a.length - b.length : a < b ? -1 : a > b ? 1 : 0;
}

export class NotificationsPoll {
	snapshot: PollSnapshot = {
		items: [],
		loaded: false,
		failure: null,
		hasOlder: false,
		loadingOlder: false,
		full: false
	};
	private readonly timer: Timer;
	private readonly now: () => number;
	private readonly intervalMs: number;
	private cancelTimer: () => void = () => {};
	private controller: AbortController | null = null;
	private olderCursor: string | null = null;
	private lastPoll = -Infinity;
	private markedUpTo: string | null = null;
	private olderFailed = false;
	private started = false;
	private listeners = new Set<(s: PollSnapshot) => void>();

	constructor(private readonly opts: PollOptions) {
		this.timer = opts.timer ?? defaultTimer;
		this.now = opts.now ?? Date.now;
		this.intervalMs = opts.intervalMs ?? POLL_INTERVAL_MS;
	}

	subscribe(fn: (s: PollSnapshot) => void): () => void {
		this.listeners.add(fn);
		fn(this.snapshot);
		return () => this.listeners.delete(fn);
	}

	private set(next: Partial<PollSnapshot>): void {
		const merged = { ...this.snapshot, ...next };
		const full = merged.items.length >= MAX_ITEMS;
		this.snapshot = { ...merged, full, hasOlder: merged.hasOlder && !full };
		for (const fn of this.listeners) fn(this.snapshot);
	}

	private readonly onVisibility = () => {
		if (this.opts.doc.visibilityState === 'visible') {
			void this.poll();
		} else {
			this.cancelTimer();
			this.controller?.abort();
			this.controller = null;
		}
	};

	private readonly onFocus = () => {
		if (this.now() - this.lastPoll >= FOCUS_GAP_MS) void this.poll();
	};

	start(): void {
		if (this.started) return;
		this.started = true;
		this.opts.doc.addEventListener('visibilitychange', this.onVisibility);
		this.opts.win.addEventListener('focus', this.onFocus);
		if (this.opts.doc.visibilityState === 'visible') void this.poll();
	}

	stop(): void {
		this.started = false;
		this.opts.doc.removeEventListener('visibilitychange', this.onVisibility);
		this.opts.win.removeEventListener('focus', this.onFocus);
		this.cancelTimer();
		this.controller?.abort();
		this.controller = null;
	}

	private arm(ms: number): void {
		this.cancelTimer();
		if (!this.started || this.opts.doc.visibilityState !== 'visible') return;
		this.cancelTimer = this.timer(() => void this.poll(), ms);
	}

	private merge(items: Notification[]): Notification[] {
		const byId = new Map(this.snapshot.items.map((n) => [n.id, n]));
		for (const n of items) if (typeof n?.id === 'string') byId.set(n.id, n);
		return [...byId.values()].sort((a, b) => compareIds(b.id, a.id)).slice(0, MAX_ITEMS);
	}

	// Reads the first page and merges it in. Runs only while started and visible, one at a time.
	private async poll(): Promise<void> {
		if (!this.started || this.controller || this.opts.doc.visibilityState !== 'visible') return;
		this.cancelTimer();
		this.lastPoll = this.now();
		const controller = new AbortController();
		this.controller = controller;
		let next = this.intervalMs;
		try {
			const page = await this.opts.fetchPage(null, controller.signal);
			if (controller.signal.aborted) return;
			const items = Array.isArray(page.items) ? page.items : [];
			if (!this.snapshot.loaded) {
				this.olderCursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			}
			this.olderFailed = false;
			this.set({
				items: this.merge(items),
				loaded: true,
				failure: null,
				hasOlder: this.olderCursor !== null
			});
			this.markRead();
		} catch (e) {
			if (controller.signal.aborted) return;
			const failure = e instanceof ApiFailure ? e : new ApiFailure('internal', 0, String(e));
			if (failure.code === 'rate_limited' && failure.retryAfter !== null) {
				next = Math.max(next, failure.retryAfter * 1000);
			}
			this.set({ failure });
		} finally {
			if (this.controller === controller) this.controller = null;
		}
		this.arm(next);
	}

	private markRead(): void {
		const newest = this.snapshot.items[0];
		if (!newest || !this.snapshot.items.some((n) => !n.read)) return;
		if (this.markedUpTo !== null && compareIds(newest.id, this.markedUpTo) <= 0) return;
		this.markedUpTo = newest.id;
		// A failed mark is tried again by the next poll that finds a newer notification.
		this.opts.markRead(newest.id).catch(() => {});
	}

	// The user's retry after a failure: an older page that failed loads again, otherwise the first
	// page is asked for at once.
	async retry(): Promise<void> {
		if (this.olderFailed) await this.loadOlder();
		else await this.poll();
	}

	async loadOlder(): Promise<void> {
		const cursor = this.olderCursor;
		if (cursor === null || this.snapshot.loadingOlder || this.snapshot.full) return;
		this.olderFailed = false;
		this.set({ loadingOlder: true });
		try {
			const page = await this.opts.fetchPage(cursor, new AbortController().signal);
			this.olderCursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			const items = Array.isArray(page.items) ? page.items : [];
			this.set({ items: this.merge(items), hasOlder: this.olderCursor !== null, failure: null });
		} catch (e) {
			const failure = e instanceof ApiFailure ? e : new ApiFailure('internal', 0, String(e));
			this.olderFailed = true;
			this.set({ failure });
		} finally {
			this.set({ loadingOlder: false });
		}
	}
}

// The first page may already be on its way, asked for as the app started (start_data.ts).
export const fetchNotifications = (cursor: string | null, signal: AbortSignal) =>
	takeStart<Page<Notification>>(notificationsPath(cursor)) ??
	api<Page<Notification>>('GET', notificationsPath(cursor), undefined, { signal });

export const markNotificationsRead = (upToId: string) =>
	api<void>('POST', '/notifications/read', { up_to_id: upToId });
