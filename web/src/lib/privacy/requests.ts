// The follow requests a private account receives (DESIGN 4.4.3): the list, approve and deny. A
// row leaves the list only once the server answered: an approval or a denial that fails keeps it,
// and a 404 on approve means the request is gone, which is also a row to take away. One call runs
// per row at a time; after a 429 no call goes out until the wait is over.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { Page, UserBrief } from '#lib/api/types.ts';
import { REQUEST_FAILURES, safetyMessage } from '#lib/safety/messages.ts';
import { ActionGuard } from '#lib/safety/guard.ts';
import { approved, denied, isolate, requestCount } from '#lib/safety/sentences.ts';

export type RequestsApi = {
	list(cursor: string | null): Promise<Page<UserBrief>>;
	approve(userId: string): Promise<void>;
	deny(userId: string): Promise<void>;
};

const BASE = '/me/follow-requests';

export const requestsApi: RequestsApi = {
	list: (cursor) =>
		api<Page<UserBrief>>(
			'GET',
			cursor === null ? BASE : `${BASE}?cursor=${encodeURIComponent(cursor)}`
		),
	approve: (id) => api<void>('POST', `${BASE}/${encodeURIComponent(id)}/approve`, {}),
	deny: (id) => api<void>('DELETE', `${BASE}/${encodeURIComponent(id)}`)
};

export type Settled = 'approved' | 'denied' | 'gone';
export type RequestRow = { user: UserBrief; busy: boolean; settled: Settled | null };

const DEFAULT_WAIT_S = 10;

export class FollowRequestsControl {
	items: RequestRow[] = [];
	loaded = false;
	loading = false;
	loadError = '';
	// The sentence for the last action: what happened, or why it did not.
	status = '';
	error = '';
	private cursor: string | null = null;
	private readonly guard: ActionGuard;

	constructor(
		private readonly api: RequestsApi = requestsApi,
		private readonly onChange: () => void = () => {},
		now: () => number = Date.now
	) {
		this.guard = new ActionGuard(now);
	}

	get more(): boolean {
		return this.cursor !== null;
	}

	// The requests still waiting; a row that was answered stays on screen but no longer counts.
	get count(): string {
		return requestCount(this.items.filter((i) => i.settled === null).length, this.more);
	}

	// True while taps on any row are ignored (an action runs, or just ended, or a 429 holds).
	locked(): boolean {
		return this.guard.locked();
	}

	// Milliseconds until taps work again; Infinity while a call runs.
	holdMs(): number {
		return this.guard.remaining();
	}

	async load(): Promise<void> {
		if (this.loading || (this.loaded && this.cursor === null)) return;
		this.loading = true;
		this.loadError = '';
		this.onChange();
		try {
			const page = await this.api.list(this.loaded ? this.cursor : null);
			const have = new Set(this.items.map((i) => i.user.id));
			const fresh = (Array.isArray(page.items) ? page.items : []).filter((u) => !have.has(u.id));
			this.items = [...this.items, ...fresh.map((user) => ({ user, busy: false, settled: null }))];
			this.cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			this.loaded = true;
		} catch (e) {
			this.loadError = safetyMessage({}, e);
		} finally {
			this.loading = false;
			this.onChange();
		}
	}

	approve(userId: string): Promise<void> {
		return this.act(userId, (id) => this.api.approve(id), 'approved', approved);
	}

	deny(userId: string): Promise<void> {
		return this.act(userId, (id) => this.api.deny(id), 'denied', denied);
	}

	// A row that was answered is never removed: it stays where it is, with its outcome, so the
	// list does not move under a finger. It goes at the next load of the screen.
	private async act(
		userId: string,
		call: (id: string) => Promise<void>,
		outcome: Settled,
		words: (name: string) => string
	): Promise<void> {
		const row = this.items.find((i) => i.user.id === userId);
		if (!row || row.busy || row.settled !== null || !this.guard.begin()) return;
		row.busy = true;
		this.status = '';
		this.error = '';
		this.onChange();
		let hold = 0;
		try {
			await call(userId);
			row.settled = outcome;
			this.status = words(isolate(row.user.username));
		} catch (e) {
			this.error = safetyMessage(REQUEST_FAILURES, e);
			if (e instanceof ApiFailure && e.code === 'not_found') row.settled = 'gone';
			else if (e instanceof ApiFailure && e.code === 'rate_limited')
				hold = (e.retryAfter !== null && e.retryAfter > 0 ? e.retryAfter : DEFAULT_WAIT_S) * 1000;
		} finally {
			row.busy = false;
			this.guard.end(hold);
		}
		this.onChange();
	}
}
