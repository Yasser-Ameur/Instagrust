// Blocks and mutes (DESIGN 4.4.3): the two lists of the settings, and the profile menu's own
// actions. A row leaves a list only once the server answered, and a 404 (it is no longer there)
// takes the row away too. One call runs per row at a time; after a 429 none goes out until the
// wait is over.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { Page, UserBrief } from '#lib/api/types.ts';
import { RELATION_FAILURES, safetyMessage } from './messages.ts';
import { ActionGuard } from './guard.ts';
import { confirmBlock, isolate, muted, reblocked, unblocked, unmuted } from './sentences.ts';

export type Kind = 'blocks' | 'mutes';

export type PeopleApi = {
	list(kind: Kind, cursor: string | null): Promise<Page<UserBrief>>;
	put(kind: Kind, userId: string): Promise<void>;
	undo(kind: Kind, userId: string): Promise<void>;
};
export type RelationApi = {
	put(kind: Kind, userId: string): Promise<void>;
	undo(kind: Kind, userId: string): Promise<void>;
};

const path = (kind: Kind, id: string): string => `/me/${kind}/${encodeURIComponent(id)}`;

export const peopleApi: PeopleApi & RelationApi = {
	list: (kind, cursor) =>
		api<Page<UserBrief>>(
			'GET',
			cursor === null ? `/me/${kind}` : `/me/${kind}?cursor=${encodeURIComponent(cursor)}`
		),
	put: (kind, id) => api<void>('PUT', path(kind, id)),
	undo: (kind, id) => api<void>('DELETE', path(kind, id))
};

// `settled` is true once the relation was taken off: the row stays where it is, with that said,
// and offers to put it back. It goes at the next load of the screen.
export type PersonRow = { user: UserBrief; busy: boolean; settled: boolean };

const DEFAULT_WAIT_S = 10;

// The wait of a 429, in seconds, or null when the failure is another.
function waitOf(e: unknown): number | null {
	if (!(e instanceof ApiFailure) || e.code !== 'rate_limited') return null;
	return e.retryAfter !== null && e.retryAfter > 0 ? e.retryAfter : DEFAULT_WAIT_S;
}

export class PeopleControl {
	items: PersonRow[] = [];
	loaded = false;
	loading = false;
	loadError = '';
	status = '';
	error = '';
	private cursor: string | null = null;
	private readonly guard: ActionGuard;

	constructor(
		readonly kind: Kind,
		private readonly api: PeopleApi = peopleApi,
		private readonly onChange: () => void = () => {},
		now: () => number = Date.now
	) {
		this.guard = new ActionGuard(now);
	}

	get more(): boolean {
		return this.cursor !== null;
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
			const page = await this.api.list(this.kind, this.loaded ? this.cursor : null);
			const have = new Set(this.items.map((i) => i.user.id));
			const fresh = (Array.isArray(page.items) ? page.items : []).filter((u) => !have.has(u.id));
			this.items = [...this.items, ...fresh.map((user) => ({ user, busy: false, settled: false }))];
			this.cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			this.loaded = true;
		} catch (e) {
			this.loadError = safetyMessage({}, e);
		} finally {
			this.loading = false;
			this.onChange();
		}
	}

	// Unblock or unmute.
	undo(userId: string): Promise<void> {
		return this.act(userId, false);
	}

	// Block again or mute again, for a row that was taken off.
	redo(userId: string): Promise<void> {
		return this.act(userId, true);
	}

	private async act(userId: string, putBack: boolean): Promise<void> {
		const row = this.items.find((i) => i.user.id === userId);
		if (!row || row.busy || row.settled !== putBack || !this.guard.begin()) return;
		row.busy = true;
		this.status = '';
		this.error = '';
		this.onChange();
		let hold = 0;
		try {
			if (putBack) await this.api.put(this.kind, userId);
			else await this.api.undo(this.kind, userId);
			row.settled = !putBack;
			const name = isolate(row.user.username);
			this.status = putBack
				? this.kind === 'blocks'
					? reblocked(name)
					: muted(name)
				: this.kind === 'blocks'
					? unblocked(name)
					: unmuted(name);
		} catch (e) {
			this.error = safetyMessage(RELATION_FAILURES, e);
			const wait = waitOf(e);
			if (wait !== null) hold = wait * 1000;
			else if (e instanceof ApiFailure && e.code === 'not_found') row.settled = true;
		} finally {
			row.busy = false;
			this.guard.end(hold);
		}
		this.onChange();
	}
}

// What the menu of a profile does to the person it shows.
export class RelationControl {
	status = '';
	error = '';
	busy = false;

	constructor(
		readonly userId: string,
		readonly name: string,
		public muting: boolean,
		private readonly api: RelationApi = peopleApi,
		private readonly onChange: () => void = () => {}
	) {}

	async toggleMute(): Promise<void> {
		if (this.busy) return;
		const next = !this.muting;
		await this.run(async () => {
			await (next ? this.api.put('mutes', this.userId) : this.api.undo('mutes', this.userId));
			this.muting = next;
			this.status = next ? muted(isolate(this.name)) : unmuted(isolate(this.name));
		});
	}

	// `confirm` shows the sentence of what blocking does and answers whether to go on. True when
	// the block was made.
	async block(confirm: (words: string) => boolean): Promise<boolean> {
		if (this.busy || !confirm(confirmBlock(isolate(this.name)))) return false;
		return this.run(() => this.api.put('blocks', this.userId));
	}

	private async run(act: () => Promise<unknown>): Promise<boolean> {
		this.busy = true;
		this.status = '';
		this.error = '';
		this.onChange();
		try {
			await act();
			return true;
		} catch (e) {
			this.error = safetyMessage(RELATION_FAILURES, e);
			return false;
		} finally {
			this.busy = false;
			this.onChange();
		}
	}
}
