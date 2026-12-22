// Username prefix search (DESIGN 4.4.3: GET /search/users?q, 1 to 30 characters, at most 20
// users). Typing is debounced; each request aborts the one before it, and an answer to anything
// but the latest query is dropped. After a 429 the next request waits for its Retry-After (10
// seconds without one). The query lives in this object only.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { UserBrief } from '#lib/api/types.ts';
import { defaultTimer, type Timer } from './store.ts';

export const MAX_QUERY = 30;
const MAX_RESULTS = 20;
const DEFAULT_WAIT_S = 10;
export type SearchStatus = 'idle' | 'too_long' | 'loading' | 'done' | 'error';
export type SearchSnapshot = {
	query: string;
	results: UserBrief[];
	status: SearchStatus;
	failure: ApiFailure | null;
};
export type SearchOptions = {
	search(q: string, signal: AbortSignal): Promise<UserBrief[]>;
	timer?: Timer;
	now?: () => number;
	debounceMs?: number;
};

export class UserSearch {
	snapshot: SearchSnapshot = { query: '', results: [], status: 'idle', failure: null };
	private readonly timer: Timer;
	private readonly debounceMs: number;
	private readonly now: () => number;
	private waitUntil = -Infinity;
	private cancelTimer: () => void = () => {};
	private controller: AbortController | null = null;
	private seq = 0;
	private listeners = new Set<(s: SearchSnapshot) => void>();

	constructor(private readonly opts: SearchOptions) {
		this.timer = opts.timer ?? defaultTimer;
		this.debounceMs = opts.debounceMs ?? 250;
		this.now = opts.now ?? Date.now;
	}

	subscribe(fn: (s: SearchSnapshot) => void): () => void {
		this.listeners.add(fn);
		fn(this.snapshot);
		return () => this.listeners.delete(fn);
	}

	private set(next: Partial<SearchSnapshot>): void {
		this.snapshot = { ...this.snapshot, ...next };
		for (const fn of this.listeners) fn(this.snapshot);
	}

	private stop(): void {
		this.cancelTimer();
		this.controller?.abort();
		this.controller = null;
		this.seq++;
	}

	input(raw: string): void {
		const query = raw.trim();
		this.stop();
		if (query === '') return this.set({ query, results: [], status: 'idle', failure: null });
		// The server counts characters; a code point is the closest the browser can count.
		if ([...query].length > MAX_QUERY) {
			return this.set({ query, results: [], status: 'too_long', failure: null });
		}
		this.set({ query });
		const delay = Math.max(this.debounceMs, this.waitUntil - this.now());
		this.cancelTimer = this.timer(() => void this.run(query), delay);
	}

	private async run(query: string): Promise<void> {
		const seq = ++this.seq;
		const controller = new AbortController();
		this.controller = controller;
		this.set({ status: 'loading', failure: null });
		try {
			const users = await this.opts.search(query, controller.signal);
			if (seq !== this.seq) return;
			const results = Array.isArray(users) ? users.slice(0, MAX_RESULTS) : [];
			this.set({ results, status: 'done' });
		} catch (e) {
			if (seq !== this.seq || controller.signal.aborted) return;
			const failure = e instanceof ApiFailure ? e : new ApiFailure('internal', 0, String(e));
			if (failure.code === 'rate_limited') {
				const seconds =
					failure.retryAfter !== null && failure.retryAfter > 0
						? failure.retryAfter
						: DEFAULT_WAIT_S;
				this.waitUntil = this.now() + seconds * 1000;
			}
			this.set({ results: [], status: 'error', failure });
		} finally {
			if (this.controller === controller) this.controller = null;
		}
	}

	dispose(): void {
		this.stop();
		this.listeners.clear();
	}
}

// Where focus goes for a key in the search page: -1 is the search box, 0 and up are the results.
// null means the key does nothing here.
export function moveFocus(index: number, key: string, count: number): number | null {
	if (count === 0) return null;
	switch (key) {
		case 'ArrowDown':
			return Math.min(index + 1, count - 1);
		case 'ArrowUp':
			return index < 0 ? null : index - 1;
		case 'Home':
			return index < 0 ? null : 0;
		case 'End':
			return index < 0 ? null : count - 1;
		case 'Escape':
			return index < 0 ? null : -1;
		default:
			return null;
	}
}

export const searchUsers = (q: string, signal: AbortSignal) =>
	api<UserBrief[]>('GET', `/search/users?q=${encodeURIComponent(q)}`, undefined, { signal });
