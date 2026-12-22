// The queue of open reports (GET /mod/queue). The server answers urgent reports first, then the
// oldest; the rows keep that order. Nothing ever moves under a finger: a refresh updates the rows
// it already shows in place, marks one that left the queue as decided and leaves it where it is,
// and holds new reports back behind one button. While a call runs, and for half a second after
// it, taps on rows are ignored, the rule of the other lists of the app (safety/guard.ts). Each
// report a page shows is written to the audit log by the server, so nothing refreshes by itself.

import { ActionGuard } from './guard.ts';
import { retryWait } from '#lib/auth/errors.ts';
import type { Id } from '#lib/api/types.ts';
import { isUrgent, onRevoke } from './access.ts';
import { modApi, type ModApi, type ModItem } from './api.ts';
import { refusal } from './messages.ts';
import { MOD_TEXT, newWaiting } from './sentences.ts';

export type Row = { item: ModItem; settled: boolean };

// The most pages one refresh or one search for a report reads.
const MAX_PAGES = 10;
// A report opened by its address is looked for in this many pages at most: each page read is
// audited on the server.
export const FIND_PAGES = 3;

const rank = (item: ModItem): number => (isUrgent(item.report.category) ? 0 : 1);

// The server's order: urgent first, then by id, which grows with time.
export function compareItems(a: ModItem, b: ModItem): number {
	const r = rank(a) - rank(b);
	if (r !== 0) return r;
	const x = BigInt(a.report.id);
	const y = BigInt(b.report.id);
	return x < y ? -1 : x > y ? 1 : 0;
}

export class QueueControl {
	rows: Row[] = [];
	waiting: ModItem[] = [];
	loaded = false;
	loading = false;
	refreshing = false;
	status = '';
	error = '';
	// The last search by id stopped before the end of the queue.
	searchStopped = false;
	private cursor: string | null = null;
	private readonly guard: ActionGuard;
	private readonly listeners = new Set<() => void>();

	constructor(
		private readonly api: Pick<ModApi, 'queue'> = modApi,
		onChange: () => void = () => {},
		now: () => number = Date.now
	) {
		this.guard = new ActionGuard(now);
		this.listeners.add(onChange);
	}

	// Calls `fn` after every change; the answer ends the subscription.
	subscribe(fn: () => void): () => void {
		this.listeners.add(fn);
		return () => this.listeners.delete(fn);
	}

	private emit(): void {
		for (const fn of this.listeners) fn();
	}

	get more(): boolean {
		return this.cursor !== null;
	}

	// True while taps on rows are ignored: a call runs, or just ended, or a 429 holds.
	locked(): boolean {
		return this.guard.locked();
	}

	holdMs(): number {
		return this.guard.remaining();
	}

	// The first page, or the next one.
	async load(): Promise<void> {
		if (this.loading || this.refreshing || (this.loaded && this.cursor === null)) return;
		if (!this.guard.begin()) return;
		this.loading = true;
		this.error = '';
		this.emit();
		let hold = 0;
		try {
			const page = await this.api.queue(this.loaded ? this.cursor : null);
			this.append(page.items);
			this.cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			this.loaded = true;
		} catch (e) {
			const r = refusal(e, 'load');
			this.error = r.words;
			hold = retryWait(e)?.ms ?? 0;
		} finally {
			this.loading = false;
			this.guard.end(hold);
		}
		this.emit();
	}

	private append(items: ModItem[]): void {
		const have = new Set([...this.rows.map((r) => r.item.report.id), ...this.waiting.map(idOf)]);
		for (const item of Array.isArray(items) ? items : []) {
			const id = item.report.id;
			if (have.has(id)) continue;
			have.add(id);
			this.rows.push({ item, settled: false });
		}
	}

	// Reads the queue again from its start, far enough to cover the rows shown. Rows already shown
	// are updated where they stand; one that is no longer open is marked as decided and stays;
	// reports that are new wait behind `showNew`.
	async refresh(): Promise<void> {
		if (this.loading || this.refreshing || !this.guard.begin()) return;
		this.refreshing = true;
		this.status = '';
		this.error = '';
		this.emit();
		let hold = 0;
		try {
			const fresh: ModItem[] = [];
			let cursor: string | null = null;
			let pages = 0;
			do {
				const page = await this.api.queue(cursor);
				fresh.push(...(Array.isArray(page.items) ? page.items : []));
				cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
				pages++;
			} while (cursor !== null && fresh.length < this.rows.length && pages < MAX_PAGES);
			this.merge(fresh, cursor !== null);
		} catch (e) {
			const r = refusal(e, 'load');
			this.error = r.words;
			hold = retryWait(e)?.ms ?? 0;
		} finally {
			this.refreshing = false;
			this.guard.end(hold);
		}
		this.emit();
	}

	private merge(fresh: ModItem[], truncated: boolean): void {
		const byId = new Map(fresh.map((i) => [i.report.id, i]));
		const last = fresh.length > 0 ? fresh[fresh.length - 1] : null;
		for (const row of this.rows) {
			const now = byId.get(row.item.report.id);
			if (now) row.item = now;
			else if (!row.settled) {
				// Absent from a range the fresh pages covered: it is not open any more.
				const covered = !truncated || (last !== null && compareItems(row.item, last) <= 0);
				if (covered) row.settled = true;
			}
		}
		const have = new Set([...this.rows.map((r) => r.item.report.id), ...this.waiting.map(idOf)]);
		// A new report is one the shown rows do not have and that sorts inside the covered range.
		for (const item of fresh) {
			if (!have.has(item.report.id)) this.waiting.push(item);
		}
		this.status = this.waiting.length > 0 ? newWaiting(this.waiting.length) : MOD_TEXT.refreshed;
	}

	// Puts the waiting reports in their place and drops the rows that were decided: a change the
	// moderator asked for, so the list may move.
	showNew(): void {
		const kept = this.rows.filter((r) => !r.settled);
		const all = [...kept.map((r) => r.item), ...this.waiting].sort(compareItems);
		const old = new Map(kept.map((r) => [r.item.report.id, r]));
		this.rows = all.map((item) => old.get(item.report.id) ?? { item, settled: false });
		this.waiting = [];
		this.status = '';
		this.emit();
	}

	// A decision the moderator just made, or one the server says someone else made first: the rows
	// stay, marked.
	markDecided(ids: Id[]): void {
		const set = new Set(ids);
		for (const row of this.rows) if (set.has(row.item.report.id)) row.settled = true;
		this.emit();
	}

	// A row for the report, reading pages until it is found (a report page opened from a link or
	// after a reload); null when the pages searched do not hold it.
	async find(id: Id): Promise<Row | null> {
		const known = () => this.rows.find((r) => r.item.report.id === id) ?? null;
		let pages = 0;
		this.searchStopped = false;
		while (!known() && (!this.loaded || this.cursor !== null) && pages < FIND_PAGES) {
			try {
				const page = await this.api.queue(this.loaded ? this.cursor : null);
				this.append(page.items);
				this.cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
				this.loaded = true;
			} catch (e) {
				this.error = refusal(e, 'load').words;
				throw e;
			}
			pages++;
		}
		const found = known();
		this.searchStopped = found === null && this.cursor !== null;
		return found;
	}

	// The report as the server now has it, read from the start of the queue (after a notice was
	// mapped, to see what the server resolved); null when the pages read do not hold it.
	async reread(id: Id): Promise<ModItem | null> {
		let cursor: string | null = null;
		for (let pages = 0; pages < MAX_PAGES; pages++) {
			const page = await this.api.queue(cursor);
			const item = (Array.isArray(page.items) ? page.items : []).find((i) => i.report.id === id);
			if (item) {
				this.replace(item);
				return item;
			}
			cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			if (cursor === null) break;
		}
		return null;
	}

	// The open reports in the queue about the same content as `item`, the item itself first. Only
	// reports not yet decided count.
	reportIdsAbout(item: ModItem): Id[] {
		const own = item.report;
		const same = (o: ModItem['report']) =>
			own.target_id !== null && o.target_id === own.target_id && o.target_type === own.target_type;
		const others = this.rows
			.filter((r) => !r.settled && r.item.report.id !== own.id && same(r.item.report))
			.map((r) => r.item.report.id);
		return [own.id, ...others];
	}

	// Replaces the item of a row after the server changed it (a notice that was mapped).
	// Everything loaded is dropped (the section was revoked).
	clear(): void {
		this.rows = [];
		this.waiting = [];
		this.cursor = null;
		this.loaded = false;
		this.status = '';
		this.error = '';
		this.emit();
	}

	replace(item: ModItem): void {
		const row = this.rows.find((r) => r.item.report.id === item.report.id);
		if (row) row.item = item;
		this.emit();
	}
}

const idOf = (i: ModItem): Id => i.report.id;

let shared: { user: Id; queue: QueueControl } | null = null;
onRevoke(() => {
	shared?.queue.clear();
	shared = null;
});

// The queue the screens of one signed in moderator share, so the report page opens on what the
// list showed. Another account gets a queue of its own.
export function sharedQueue(user: Id): QueueControl {
	if (!shared || shared.user !== user) shared = { user, queue: new QueueControl(modApi) };
	return shared.queue;
}
