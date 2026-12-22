// The conversations of the signed in user, as this browser's device keeps them (DESIGN 4.10): the
// list with its requests, joining from a Welcome, catching up from the ack point, the adds and
// removals this device commits, rejoining, and the checks that stand between a contact's key and a
// commit. `Chat` is bound to one user and one device and to the chat store opened for them; every
// operation that changes MLS state or the records runs one at a time (`run`), and `close` ends
// them all before the store closes, so nothing of one user reaches the next one's session.
//
// What is never done here: nothing decrypted, no key and no MLS state is written anywhere but the
// ChatStore, logged, put in an address or kept in localStorage or sessionStorage.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { Conversation, Directory, Envelope, PendingAdd, WelcomeView } from '#lib/api/types.ts';
import { DeviceError, readDevice, ownDirectory } from './device.ts';
import { digestOf, unpackState, type Applied } from './applied.ts';
import { MLS_STATE, updateClient, withStateLock } from './keypackages.ts';
import {
	chatModule,
	fromBase64,
	type ChatClient,
	type ChatModule,
	type CommitOut,
	type Dev,
	type Joined,
	type Processed
} from './mls.ts';
import { confirmPin, readPins, updatePins } from './pins.ts';
import {
	NothingToDo,
	ownCommit,
	resumeCommit,
	enqueueText,
	sendQueued,
	sendAttachmentLocked,
	attemptSend,
	flushControls,
	hex32,
	queueRename,
	renameLocked,
	syncAfterAdd,
	type SendOutcome
} from './send.ts';
import { cleanName, readNameMessage, takeName, type NameMessage } from './group_name.ts';
import { sendAttachmentSaid, type SendInput } from './attachment_send.ts';
import {
	attachmentLabel,
	parseAttachment,
	type AttachmentRef,
	type StreamModule
} from './attachments.ts';
import { ChatStoreError, openStore, type ChatStore, type PrfProvider } from './store.ts';
import {
	ChatError,
	WORDS,
	acknowledgeStatement,
	clearContactChange,
	mlsKind,
	readContactChanges,
	readRecord,
	recordContactChanges,
	statementNeeded,
	updateRecord,
	groupCode,
	epochOf,
	type ContactChange
} from './warnings.ts';

// What the server says about one conversation (DESIGN 4.4.2 Conversation).
export type ConversationView = Conversation;

// A listed Welcome (DESIGN 4.4.2 WelcomeRow): the group id, the epoch, the whole roster at that
// epoch and the devices the same commit added, all written by the server from its own state when
// the commit was accepted.
export type WelcomeRow = WelcomeView & {
	group_id: string;
	epoch: number;
	roster: string[];
	added: string[];
};

export type OutboxEntry = {
	id: string;
	text: string;
	// The attachment this message carries, when it is one; `text` is then its label.
	attachment?: AttachmentRef;
	// A control message of the group name, which the thread does not draw as a pending message: a
	// rename a person asked for, or the current name said again after an add (its fields are
	// filled in when it is first encrypted, so a retry says the same thing).
	control?: { kind: 'rename'; name: string | null } | { kind: 'sync'; name?: string; at?: number };
	ts: number;
	// The ciphertext made for this message, kept so a retry sends the same bytes, and the epoch it
	// was made at: it is made again when the record's epoch is above it.
	ct: string | null;
	ctEpoch?: number;
	state: 'new' | 'unknown' | 'failed';
	tries: number;
};

export type PendingCommit = {
	groupId: string;
	msgId: string;
	commit: string;
	welcome: string | null;
	adds: string[];
	removes: string[];
	epoch: number;
};

export type ConvWarning = { kind: 'refused' | 'gap'; at: number; acked: boolean };

export type ConvRecord = {
	id: string;
	groupId: string | null;
	// The highest seq this device has handled; the next fetch starts after it.
	lastSeq: number;
	acked: number;
	epoch: number;
	closed: null | 'evicted' | 'left' | 'declined';
	rejoin: 'none' | 'requested' | 'refused';
	warning: ConvWarning | null;
	outbox: OutboxEntry[];
	pages: number;
	firstSent: boolean;
	last: { text: string; ts: number; own: boolean } | null;
	pendingCommit: PendingCommit | null;
	// The other user of a direct conversation, so a closed one can be started again.
	peer: string | null;
	peerName: string | null;
	// The epoch this device joined at: an application message from before it cannot be read here.
	joinEpoch: number;
	// Rejoin requests made since the group last worked, and whether they have run out.
	asks: number;
	stuck: boolean;
	// When the last automatic or manual ask was made, and the Welcome rows the module refused.
	askedAt: number;
	refusedRows: string[];
	// The name the members gave a group (DESIGN 4.10.11), the place of the message that set it and
	// the user who set it. The server holds none of the three.
	name: string | null;
	nameAt: number;
	nameBy: string | null;
	// The last name this device knew for each member of a group, so a message already shown keeps
	// the name of a sender the server stops listing (one who left, or whose account is being
	// deleted). Never fetched for them again. Absent in a record from before it existed.
	known?: Record<string, string>;
	// When this device first saw a member gone (left or removed), for the line that says so.
	goneAt?: Record<string, number>;
};

export type LogEntry = {
	seq: number;
	id: string;
	user: string | null;
	ts: number;
	own: boolean;
	kind: 'text' | 'attachment' | 'rename' | 'unsupported' | 'unreadable' | 'gap';
	text: string;
	attachment?: AttachmentRef;
};

export type Block = { userId: string; reason: 'rotation_due' | 'missing' | ContactChange['kind'] };

export type ConvItem = {
	id: string;
	name: string;
	isDirect: boolean;
	// The display names of the other members, for the badge of a group.
	others: string[];
	request: boolean;
	closed: ConvRecord['closed'];
	unread: boolean;
	preview: string;
	warning: boolean;
	lastSeq: number;
	// The name the members gave a group; null for a direct conversation and a group with none.
	groupName: string | null;
};

const PAGE = 100;
// Rejoin requests that may go unanswered before the group is called stuck.
const RESTART_AFTER = 3;
// The wait before the next automatic ask, by the asks already made: none, 5 s, 30 s.
const ASK_WAIT_MS = [0, 5_000, 30_000];
const REFUSED_ROWS_KEPT = 20;
const CLAIM_RETRY_MS = [2_000, 10_000, 30_000];

const blank = (id: string): ConvRecord => ({
	id,
	groupId: null,
	lastSeq: 0,
	acked: 0,
	epoch: 0,
	closed: null,
	rejoin: 'none',
	warning: null,
	outbox: [],
	pages: 0,
	firstSent: false,
	last: null,
	pendingCommit: null,
	peer: null,
	peerName: null,
	joinEpoch: 0,
	asks: 0,
	stuck: false,
	askedAt: 0,
	refusedRows: [],
	name: null,
	nameAt: 0,
	nameBy: null
});

// The one place the server's words for a Welcome are read (DESIGN 4.10.5 step "Invited devices").
// All four come from the listing row the server wrote, never from the Welcome itself: the group
// id, the epoch, the device ids that are leaves, and the ones the Welcome's commit added.
export function welcomeExpectations(row: WelcomeRow): {
	groupId: string;
	epoch: number;
	devices: string[];
	added: string[];
} {
	const ids = (v: unknown): v is string[] =>
		Array.isArray(v) && v.every((x) => typeof x === 'string');
	// A row without these four is not one the server wrote: refused, never guessed at.
	if (
		typeof row.group_id !== 'string' ||
		!Number.isSafeInteger(row.epoch) ||
		!ids(row.roster) ||
		!ids(row.added)
	)
		throw new ChatError('refused');
	return { groupId: row.group_id, epoch: row.epoch, devices: row.roster, added: row.added };
}

export type ChatIO = {
	userId: string;
	module?: () => Promise<ChatModule>;
	now?: () => number;
	store?: ChatStore;
	prf?: PrfProvider | null;
	// True while the user's own chat key is in the warning state of the devices page.
	ownKeyWarning?: () => boolean;
	// Waits, replaceable in tests.
	sleep?: (ms: number) => Promise<void>;
	// The waits before the automatic retries of an UNKNOWN send.
	retryMs?: number[];
	// How long a request made while this chat holds the lock of the MLS state may take.
	lockRequestMs?: number;
};

const LOCK_REQUEST_MS = 30_000;
const aborted = (e: unknown): boolean => e instanceof Error && e.name === 'AbortError';

export class Chat {
	readonly userId: string;
	readonly deviceId: string;
	readonly store: ChatStore;
	readonly module: () => Promise<ChatModule>;
	private readonly nowFn: () => number;
	private readonly ownStore: boolean;
	private readonly io: ChatIO;
	private closed = false;
	// How many holds of the state lock this chat has now; a request made inside one has a time limit.
	private lockUse = 0;
	private readonly abort = new AbortController();
	private chain: Promise<unknown> = Promise.resolve();
	private readonly timers = new Set<ReturnType<typeof setTimeout>>();
	private readonly stoppers = new Set<() => void>();
	private readonly listeners = new Set<(id: string | null) => void>();
	// The other tabs of this profile hear what this tab saves, so each draws from the saved record
	// and no tab says what only it knows (a tab that asked to rejoin, a tab that did not).
	private readonly tabs: BroadcastChannel | null;

	private constructor(io: ChatIO, store: ChatStore, deviceId: string, ownStore: boolean) {
		this.io = io;
		this.userId = io.userId;
		this.store = store;
		this.deviceId = deviceId;
		this.ownStore = ownStore;
		this.module = io.module ?? chatModule;
		this.nowFn = io.now ?? Date.now;
		this.tabs =
			typeof BroadcastChannel === 'function'
				? new BroadcastChannel(`sn-chat-changed:${io.userId}`)
				: null;
		if (this.tabs)
			this.tabs.onmessage = (e: MessageEvent) => {
				if (this.closed) return;
				const id = typeof e.data === 'string' ? e.data : null;
				for (const l of this.listeners) l(id);
			};
	}

	static async open(io: ChatIO): Promise<Chat> {
		const store = io.store ?? (await openStore(io.userId, { prf: io.prf }));
		const device = await readDevice(store);
		if (!device?.deviceId) {
			if (!io.store) store.close();
			throw new ChatError('no_device');
		}
		return new Chat(io, store, device.deviceId, !io.store);
	}

	get retryMs(): number[] {
		return this.io.retryMs ?? [2_000, 6_000, 15_000];
	}

	get isClosed(): boolean {
		return this.closed;
	}
	now(): number {
		return this.nowFn();
	}
	nowMs(): bigint {
		return BigInt(this.nowFn());
	}

	// Runs one operation after the ones before it. After `close` nothing runs.
	run<T>(fn: () => Promise<T>): Promise<T> {
		const turn = this.chain.then(async () => {
			if (this.closed) throw new ChatError('closed');
			try {
				return await fn();
			} catch (e) {
				// A wait for the lock of another tab that the close ended.
				if (this.closed && aborted(e)) throw new ChatError('closed');
				throw e;
			}
		});
		this.chain = turn.then(
			() => undefined,
			() => undefined
		);
		return turn;
	}

	// Ends everything this chat has going, then closes its store: first no more requests and no
	// more waiting sends, then the operations under way finish refused, then the store closes, so a
	// late write cannot land in the next user's database.
	async close(): Promise<void> {
		if (this.closed) return;
		this.closed = true;
		for (const stop of this.stoppers) stop();
		this.stoppers.clear();
		for (const t of this.timers) clearTimeout(t);
		this.timers.clear();
		this.abort.abort();
		await this.chain;
		this.listeners.clear();
		this.tabs?.close();
		if (this.ownStore) this.store.close();
	}

	// For the socket and the screens: something to stop when this chat closes.
	onClose(stop: () => void): void {
		if (this.closed) stop();
		else this.stoppers.add(stop);
	}

	// Told when a conversation's records changed (its id), or the list did (null).
	onChange(listener: (id: string | null) => void): () => void {
		this.listeners.add(listener);
		return () => this.listeners.delete(listener);
	}
	changed(id: string | null): void {
		for (const l of this.listeners) l(id);
		try {
			this.tabs?.postMessage(id);
		} catch {
			// A channel that is closed tells nobody.
		}
	}

	/** @internal */
	later(ms: number, fn: () => void): void {
		if (this.closed) return;
		const t = setTimeout(() => {
			this.timers.delete(t);
			if (!this.closed) fn();
		}, ms);
		this.timers.add(t);
	}

	/** @internal */
	async sleep(ms: number): Promise<void> {
		if (this.io.sleep) return this.io.sleep(ms);
		await new Promise<void>((resolve) => this.later(ms, resolve));
		if (this.closed) throw new ChatError('closed');
	}

	/** @internal */
	async http<T>(
		method: 'GET' | 'POST' | 'PUT' | 'DELETE',
		path: string,
		body?: unknown
	): Promise<T> {
		if (this.closed) throw new ChatError('closed');
		// A request made while this chat holds the lock of the MLS state ends after a time limit,
		// so one that gets no answer cannot hold every other tab's sends and reads for good.
		const limited = this.lockUse > 0;
		const own = new AbortController();
		const stop = () => own.abort();
		let timedOut = false;
		let timer: ReturnType<typeof setTimeout> | undefined;
		if (limited) {
			this.abort.signal.addEventListener('abort', stop, { once: true });
			timer = setTimeout(() => {
				timedOut = true;
				own.abort();
			}, this.io.lockRequestMs ?? LOCK_REQUEST_MS);
		}
		try {
			return await api<T>(method, path, body, {
				signal: limited ? own.signal : this.abort.signal
			});
		} catch (e) {
			if (this.closed) throw new ChatError('closed');
			// A failure to retry, as an unreachable server is.
			if (timedOut) throw new ApiFailure('unavailable', 0, 'the request took too long');
			throw e;
		} finally {
			clearTimeout(timer);
			this.abort.signal.removeEventListener('abort', stop);
		}
	}

	// ---------------------------------------------------------------- records

	async rec(id: string): Promise<ConvRecord> {
		return readRecord(this.store, `conv:${id}`, () => blank(id));
	}

	/** @internal */
	async update(id: string, change: (r: ConvRecord) => void): Promise<ConvRecord> {
		if (this.closed) throw new ChatError('closed');
		const next = await updateRecord(
			this.store,
			`conv:${id}`,
			() => blank(id),
			(r) => {
				change(r);
				return r;
			}
		);
		// The index is written only when it lacks the conversation: most writes of a record are of a
		// conversation it already lists, and a receiving page writes as little as it can before it
		// saves the MLS state.
		const index = await readRecord(this.store, 'chat_index', () => ({ ids: [] as string[] }));
		if (!index.ids.includes(id))
			await updateRecord(
				this.store,
				'chat_index',
				() => ({ ids: [] as string[] }),
				(i) => (i.ids.includes(id) ? i : { ids: [...i.ids, id] })
			);
		this.changed(id);
		return next;
	}

	private logName = (id: string, page: number) => `log:${id}:${page}`;

	/** @internal */
	async appendLog(id: string, entries: LogEntry[], seq?: number): Promise<void> {
		if (entries.length === 0 && seq === undefined) return;
		const dec = new TextDecoder();
		const read = async (page: number) => {
			const held = await this.store.read(this.logName(id, page));
			return {
				entries: held ? (JSON.parse(dec.decode(held.bytes)) as LogEntry[]) : [],
				version: held?.version ?? null,
				exists: held !== null
			};
		};
		// A page is written only over the version read, and the work is redone when another tab
		// wrote it first: two tabs cannot overwrite each other's entries.
		for (let attempt = 0; attempt < 8; attempt++) {
			const rec = await this.rec(id);
			let page = Math.max(0, rec.pages - 1);
			let held = await read(page);
			// A page another tab started and has not yet counted in the record.
			for (let next = await read(page + 1); next.exists; next = await read(page + 1)) {
				page += 1;
				held = next;
			}
			// The page before the last is read too, so a replay that crosses a page is still seen.
			const before = page > 0 ? (await read(page - 1)).entries : [];
			let pages = Math.max(1, rec.pages, page + 1);
			const writes: { name: string; bytes: Uint8Array; version: number | null }[] = [];
			let current = held.entries;
			let version = held.version;
			for (const e of entries) {
				if ([...before, ...current].some((h) => h.id === e.id || (e.seq > 0 && h.seq === e.seq)))
					continue;
				if (current.length >= PAGE) {
					writes.push({ name: this.logName(id, page), bytes: enc(current), version });
					page += 1;
					pages += 1;
					current = [];
					version = null;
				}
				current.push(e);
			}
			writes.push({ name: this.logName(id, page), bytes: enc(current), version });
			let landed = true;
			for (const w of writes) {
				if (!(await this.store.putIf(w.name, w.bytes, w.version))) {
					landed = false;
					break;
				}
			}
			if (!landed) continue;
			const last = [...entries].reverse().find((e) => e.kind === 'text' || e.kind === 'attachment');
			// `seq`, when given, is the place the entries bring the log to, written in the same record.
			await this.update(id, (r) => {
				r.pages = Math.max(r.pages, pages);
				if (last) r.last = { text: last.text.slice(0, 120), ts: last.ts, own: last.own };
				if (seq !== undefined) r.lastSeq = Math.max(r.lastSeq, seq);
			});
			return;
		}
		throw new ChatError('busy');
	}

	// The newest `count` entries of a conversation's log, oldest first.
	async readLog(id: string, count: number): Promise<{ entries: LogEntry[]; more: boolean }> {
		const rec = await this.rec(id);
		let out: LogEntry[] = [];
		let page = rec.pages - 1;
		while (page >= 0 && out.length < count) {
			const held = await readRecord<LogEntry[]>(this.store, this.logName(id, page), () => []);
			out = [...held, ...out];
			page -= 1;
		}
		return { entries: out.slice(-count), more: out.length > count || page >= 0 };
	}

	// -------------------------------------------------------------- MLS state

	/** @internal Runs `fn` holding the lock of this user's MLS state, and nothing that waits on a network. */
	async locked<T>(fn: () => Promise<T>): Promise<T> {
		// The operations of one chat run one at a time, so code that runs while this chat holds the
		// lock is part of the operation that took it: it does not ask again (the lock is not
		// reentrant), and a commit can be made, sent and merged as one step.
		if (this.lockUse > 0) return fn();
		try {
			return await withStateLock(
				this.userId,
				async () => {
					this.lockUse += 1;
					try {
						return await fn();
					} finally {
						this.lockUse -= 1;
					}
				},
				this.abort.signal
			);
		} catch (e) {
			if (this.closed && aborted(e)) throw new ChatError('closed');
			throw e;
		}
	}

	/** @internal Runs `fn` on the loaded client and saves the state when it returns. */
	async withClient<T>(
		fn: (c: ReturnType<ChatModule['MlsClient']['create']>, applied: Applied) => T,
		settle?: (out: T) => Promise<void>,
		// True from code that already holds the state lock (ingest).
		locked = false
	): Promise<T> {
		for (let attempt = 0; attempt < 5; attempt++) {
			if (this.closed) throw new ChatError('closed');
			const out = await updateClient(
				this.store,
				{
					userId: this.userId,
					deviceId: this.deviceId,
					module: this.module,
					now: this.nowFn,
					locked: locked || this.lockUse > 0,
					signal: this.abort.signal
				},
				(c, applied) => ({ v: fn(c, applied) }),
				settle && ((o) => settle(o.v))
			);
			if (out) return out.v;
		}
		throw new ChatError('busy');
	}

	/** @internal Reads the state without saving it. */
	async peek<T>(fn: (c: ChatClient) => T): Promise<T> {
		const held = await this.store.get(MLS_STATE);
		if (!held) throw new Error('unknown group');
		const mod = await this.module();
		const c = mod.MlsClient.load(unpackState(held).state);
		try {
			return fn(c);
		} finally {
			c.free?.();
		}
	}

	// ------------------------------------------------------ directories, pins

	async directory(userId: string): Promise<Directory | null> {
		try {
			return await this.http<Directory>('GET', `/users/${userId}/devices`);
		} catch (e) {
			if (e instanceof ApiFailure && e.status === 404) return null;
			throw e;
		}
	}

	// Fetches the directories of these users and updates the pins of everyone but the user: the own
	// key is pinned only from a key proven against the seed (DECISIONS Revision 55), never from
	// what a directory serves. Changes of a contact's key are kept until confirmed.
	/** @internal */
	async directories(userIds: string[], pin = true): Promise<Directory[]> {
		const out: Directory[] = [];
		for (const id of [...new Set(userIds)]) {
			const d = await this.directory(id);
			if (d) out.push(d);
		}
		if (pin) {
			const others = out.filter((d) => d.user_id !== this.userId);
			if (others.length) {
				const { changed } = await updatePins(this.store, others, this.module);
				await recordContactChanges(
					this.store,
					changed.map((change) => ({
						change,
						key: others.find((d) => d.user_id === change.user_id)!.identity_key
					})),
					this.now()
				);
			}
		}
		return out;
	}

	// What stands between the user and an add or a first message to these people.
	async gate(userIds: string[]): Promise<{ directories: Directory[]; blocked: Block[] }> {
		const wanted = [...new Set(userIds)];
		const directories = await this.directories(wanted);
		const blocked: Block[] = [];
		const pins = await readPins(this.store);
		let changes = await readContactChanges(this.store);
		for (const id of wanted) {
			const d = directories.find((x) => x.user_id === id);
			if (!d) {
				blocked.push({ userId: id, reason: 'missing' });
				continue;
			}
			if (d.rotation_due) blocked.push({ userId: id, reason: 'rotation_due' });
			const held = changes[id];
			// A key that went back to the pinned one needs no confirmation.
			if (held && held.kind !== 'rotated' && pins[id]?.identity_key === d.identity_key) {
				await clearContactChange(this.store, id);
				changes = await readContactChanges(this.store);
				continue;
			}
			if (held && id !== this.userId) blocked.push({ userId: id, reason: held.kind });
		}
		return { directories, blocked };
	}

	// The user confirmed a contact's change. A reset or an unexplained change pins the key the
	// directory serves now, but only when it is the key the warning was raised for.
	confirmContact(userId: string): Promise<void> {
		return this.run(async () => {
			const held = (await readContactChanges(this.store))[userId];
			if (!held) return;
			if (held.kind !== 'rotated') {
				const d = await this.directory(userId);
				if (!d) throw new ChatError('blocked', [userId]);
				if (d.identity_key !== held.key) {
					await recordContactChanges(
						this.store,
						[{ change: { user_id: userId, kind: 'unexplained' }, key: d.identity_key }],
						this.now()
					);
					throw new ChatError('warning', [userId]);
				}
				await confirmPin(this.store, d);
			}
			await clearContactChange(this.store, userId);
			this.changed(null);
		});
	}

	contactChanges(): Promise<Record<string, ContactChange>> {
		return readContactChanges(this.store);
	}

	needsStatement(): Promise<boolean> {
		return statementNeeded(this.store);
	}
	async acknowledgeStatement(): Promise<void> {
		await acknowledgeStatement(this.store, this.now());
		this.changed(null);
		// A group name chosen while the group was made waited for this.
		await this.run(async () => {
			const index = await readRecord(this.store, 'chat_index', () => ({ ids: [] as string[] }));
			for (const id of index.ids) await this.flushControls(id);
		});
	}

	/** @internal */
	async assertGate(userIds: string[]): Promise<Directory[]> {
		if (this.io.ownKeyWarning?.()) throw new ChatError('own_key');
		const { directories, blocked } = await this.gate(userIds);
		if (blocked.length) {
			const missing = blocked.every((b) => b.reason === 'missing');
			throw new ChatError(
				missing ? 'no_devices' : 'blocked',
				blocked.map((b) => b.userId),
				blocked.map((b) => b.reason)
			);
		}
		return directories;
	}

	// --------------------------------------------------------------- reading

	async view(id: string): Promise<ConversationView | null> {
		try {
			return await this.http<ConversationView>('GET', `/conversations/${id}`);
		} catch (e) {
			if (e instanceof ApiFailure && e.status === 404) return null;
			throw e;
		}
	}

	private async views(): Promise<ConversationView[]> {
		const out: ConversationView[] = [];
		let cursor: string | null = null;
		for (let page = 0; page < 8; page++) {
			const answer: { items: ConversationView[]; next_cursor: string | null } = await this.http(
				'GET',
				`/conversations?limit=50${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ''}`
			);
			out.push(...answer.items);
			cursor = answer.next_cursor;
			if (!cursor) break;
		}
		return out;
	}

	private nameOf(c: ConversationView): string {
		const others = c.members.filter(
			(m) => m.user.id !== this.userId && ['accepted', 'requested'].includes(m.state)
		);
		if (c.is_direct) return others[0]?.user.display_name || others[0]?.user.username || '';
		const names = others.slice(0, 3).map((m) => m.user.display_name || m.user.username);
		return names.join(', ') + (others.length > 3 ? ` and ${others.length - 3} more` : '');
	}

	async list(): Promise<ConvItem[]> {
		const views = await this.views();
		const items: ConvItem[] = [];
		const seen = new Set<string>();
		for (const v of views) {
			seen.add(v.id);
			const r = await this.rec(v.id);
			const request = v.my_state === 'requested';
			items.push({
				id: v.id,
				name: this.nameOf(v),
				isDirect: v.is_direct,
				others: v.members
					.filter((m) => m.user.id !== this.userId && ['accepted', 'requested'].includes(m.state))
					.map((m) => m.user.display_name || m.user.username),
				request,
				closed: r.closed,
				unread: !request && v.last_seq > (v.my_acked_seq ?? 0) && !r.last?.own,
				// A request shows no text: its words wait for the user to accept.
				preview: request ? WORDS.requestHidden : (r.last?.text ?? ''),
				warning: !!r.warning && !r.warning.acked,
				lastSeq: v.last_seq,
				groupName: v.is_direct ? null : (r.name ?? null)
			});
		}
		const index = await readRecord(this.store, 'chat_index', () => ({ ids: [] as string[] }));
		for (const id of index.ids) {
			if (seen.has(id)) continue;
			const r = await this.rec(id);
			if (!r.closed) continue;
			items.push({
				id,
				name: r.peerName ?? '',
				isDirect: r.peer !== null,
				others: r.peerName ? [r.peerName] : [],
				request: false,
				closed: r.closed,
				unread: false,
				preview: '',
				warning: false,
				lastSeq: r.lastSeq,
				groupName: r.peer === null ? (r.name ?? null) : null
			});
		}
		return items;
	}

	// ---------------------------------------------------------------- joining

	private async joinWelcomesLocked(): Promise<void> {
		const all = await this.http<WelcomeRow[]>('GET', `/devices/${this.deviceId}/welcomes`);
		// Only the newest Welcome of a conversation can join: an older one is spent.
		const newest = new Map<string, WelcomeRow>();
		for (const w of all) {
			const held = newest.get(w.conversation_id);
			if (!held || w.commit_seq > held.commit_seq) newest.set(w.conversation_id, w);
		}
		for (const w of all) {
			if (newest.get(w.conversation_id) !== w) await this.spend(w);
		}
		for (const w of newest.values()) {
			try {
				await this.joinOne(w);
			} catch (e) {
				if (e instanceof ChatError && e.kind === 'closed') throw e;
				// A failing store is told to the screen; the row stays and is tried at the next sync.
				if (e instanceof ChatStoreError) throw e;
			}
		}
	}

	private async spend(w: WelcomeView): Promise<void> {
		try {
			await this.http<void>('DELETE', `/devices/${this.deviceId}/welcomes/${w.id}`);
		} catch (e) {
			if (e instanceof ChatError && e.kind === 'closed') throw e;
		}
	}

	private async joinOne(w: WelcomeRow): Promise<void> {
		const id = w.conversation_id;
		// A row the module refused already is spent, never tried again.
		if ((await this.rec(id)).refusedRows.includes(w.id)) return this.spend(w);
		let lastError: unknown = null;
		for (let attempt = 0; attempt < 4; attempt++) {
			const view = await this.view(id);
			if (!view) return this.spend(w);
			let exp: ReturnType<typeof welcomeExpectations>;
			try {
				exp = welcomeExpectations(w);
			} catch {
				break;
			}
			// A device belongs to the user whose directory lists it: every member's is fetched.
			const users = view.members
				.filter((m) => ['accepted', 'requested'].includes(m.state))
				.map((m) => m.user.id);
			const directories = await this.directories([...new Set([...users, this.userId])]);
			const pins = await readPins(this.store);
			const other = view.is_direct
				? view.members.find((m) => m.user.id !== this.userId)?.user
				: undefined;
			// The record and the state are read, the Welcome joined and the record written as one step
			// under the lock of the state. A tab that waited for the lock finds the join the other tab
			// made, in the state and in the record, and takes the Welcome as joined already. Reading the
			// record before the lock would hand the module a Welcome the saved state has reached; it
			// refuses that (Untrusted) and the device would ask to rejoin again, once more for each tab.
			const step = await this.locked(async () => {
				const asked = await this.rec(id);
				const rejoining = asked.groupId === exp.groupId && asked.rejoin !== 'none';
				let joined: { group_id: string; epoch: number; already: boolean };
				try {
					// A Welcome for a group this device holds at that epoch or later was joined already (by
					// another tab, or by this page before it died). A device that is rejoining has a stale
					// copy of the group on purpose, so a Welcome at or below that copy's epoch is not
					// "already joined" there: it goes to the module and is refused.
					joined = await this.withClient((c) => {
						const held = epochOf(c, exp.groupId);
						if (!rejoining && held !== null && held >= exp.epoch)
							return { group_id: exp.groupId, epoch: held, already: true as const };
						return {
							...(JSON.parse(
								c.join(
									w.welcome,
									exp.groupId,
									String(exp.epoch),
									JSON.stringify(exp.devices),
									JSON.stringify(exp.added),
									JSON.stringify(directories),
									JSON.stringify(pins),
									this.nowMs()
								)
							) as Joined),
							already: false as const
						};
					});
				} catch (e) {
					// Only the join is the module's answer on the Welcome. A failure of the store, of the device or
					// of the chat itself says nothing about it and is not a refusal.
					if (e instanceof ChatError || e instanceof ChatStoreError || e instanceof DeviceError)
						throw e;
					return { failed: e };
				}
				// A device that stopped (a commit it missed, a gap) and rejoins may have missed
				// messages in between, and says so at this point of the thread.
				const before = await this.rec(id);
				const rejoined = before.rejoin !== 'none';
				// A record that already holds this group is left as it is; one that does not (a page died
				// after the save, before the record) is written from the state.
				const known = joined.already && before.groupId === exp.groupId && !before.closed;
				if (!known)
					await this.update(id, (r) => {
						r.groupId = joined.group_id;
						r.epoch = joined.epoch;
						r.joinEpoch = exp.epoch;
						r.lastSeq = joined.already ? Math.max(r.lastSeq, w.commit_seq) : w.commit_seq;
						r.closed = null;
						r.rejoin = 'none';
						if (other) {
							r.peer = other.id;
							r.peerName = other.display_name || other.username;
						}
					});
				if (rejoined)
					await this.appendLog(id, [
						{
							seq: 0,
							id: `gap${w.id}`,
							user: null,
							ts: this.now(),
							own: false,
							kind: 'gap',
							text: WORDS.missing
						}
					]);
				return { failed: undefined };
			});
			if (step.failed !== undefined) {
				lastError = step.failed;
				// A missing or mangled argument: fetch what is there and call again.
				if (mlsKind(step.failed) === 'input' && attempt < 3) continue;
				break;
			}
			await this.spend(w);
			await this.catchUpLocked(id);
			return;
		}
		void lastError;
		// A refused Welcome keeps nothing: warn, stop sending, ask to rejoin.
		await this.update(id, (r) => {
			r.refusedRows = [...r.refusedRows, w.id].slice(-REFUSED_ROWS_KEPT);
		});
		await this.spend(w);
		await this.refuse(id, 'refused');
	}

	// ---------------------------------------------------------------- catch up

	private async fetchPage(id: string, after: number, limit = 200) {
		return this.http<{
			items: Envelope[];
			last_seq: number;
			gap: { from: number; to: number } | null;
		}>(
			'GET',
			`/conversations/${id}/messages?device_id=${this.deviceId}&after_seq=${after}&limit=${limit}`
		);
	}

	/** @internal Fetches from the point this device reached and handles everything in order. */
	async catchUpLocked(id: string): Promise<void> {
		for (let round = 0; round < 50; round++) {
			let rec = await this.rec(id);
			if (!rec.groupId || rec.closed || rec.rejoin !== 'none') return;
			const page = await this.fetchPage(id, rec.lastSeq);
			if (page.gap) {
				await this.refuse(id, 'gap');
				return;
			}
			const items = [...page.items].sort((a, b) => a.seq - b.seq);
			if (items.length === 0) break;
			for (const env of items) {
				rec = await this.rec(id);
				if (!rec.groupId || rec.closed || rec.rejoin !== 'none') return;
				if (env.seq <= rec.lastSeq) continue;
				if ((await this.ingest(id, env)) === 'stop') return;
			}
			if ((await this.rec(id)).lastSeq >= page.last_seq) break;
		}
		// A catch up that ran to its end shows the group works: the asks start again.
		if ((await this.rec(id)).asks > 0)
			await this.update(id, (r) => {
				r.asks = 0;
				r.stuck = false;
			});
		await this.ackLocked(id);
	}

	/** @internal */
	async ackLocked(id: string): Promise<void> {
		const rec = await this.rec(id);
		// A request has no read state until it is accepted.
		if (rec.lastSeq <= rec.acked || !rec.groupId || rec.closed) return;
		const view = await this.view(id);
		if (!view || view.my_state !== 'accepted') return;
		try {
			await this.http<void>('POST', `/conversations/${id}/ack`, {
				device_id: this.deviceId,
				seq: rec.lastSeq
			});
			await this.update(id, (r) => (r.acked = Math.max(r.acked, rec.lastSeq)));
		} catch (e) {
			if (e instanceof ChatError) throw e;
			// An ack that failed is sent with the next one.
		}
	}

	private async advance(id: string, seq: number): Promise<void> {
		await this.update(id, (r) => (r.lastSeq = Math.max(r.lastSeq, seq)));
	}

	// One envelope: 'ok' to go on, 'stop' when this conversation takes nothing more until a rejoin.
	/** @internal */
	async ingest(id: string, env: Envelope): Promise<'ok' | 'stop'> {
		// One envelope at a time across the tabs of this device, from the read of the place to the
		// write of the state: a tab that waited for the lock finds the place moved by the one before
		// it, and does not read the same envelope again. What the envelope needs from the network
		// (the directories of a commit's adds) is fetched before the lock is taken, and the request
		// to rejoin after it is let go; a request made inside the lock has a time limit.
		const ahead = env.content_type === 'commit' ? await this.directoriesOfCommit(id, env) : [];
		const out = await this.locked(async () => {
			const rec = await this.rec(id);
			if (!rec.groupId || rec.closed || rec.rejoin !== 'none') return 'stop';
			if (env.seq <= rec.lastSeq) return 'ok';
			if (env.content_type === 'proposal') {
				// A proposal is never accepted and never retried.
				await this.advance(id, env.seq);
				return 'ok';
			}
			return env.content_type === 'commit'
				? this.ingestCommit(id, env, ahead)
				: this.ingestApplication(id, env);
		});
		if (out !== 'refuse') return out;
		await this.requestRejoin(id);
		return 'stop';
	}

	private async directoriesOfCommit(id: string, env: Envelope): Promise<Directory[]> {
		const adds = env.declared?.adds ?? [];
		return this.directories([...(await this.usersOfAdds(id, adds))]);
	}

	private async refetch(id: string, env: Envelope): Promise<Envelope> {
		const page = await this.fetchPage(id, env.seq - 1, 1);
		return page.items.find((e) => e.seq === env.seq) ?? env;
	}

	// What a group name message does to the record, in the same step that logs it. A name is kept
	// only for a group, and only when its place is above the one held, so two renames close
	// together leave the name of the one the server ordered last on every device. A repeat of the
	// name (the sync after an add) makes no line. A sync older than this device's own name, from a
	// device that named the group, is answered with the name again (flushed after the read).
	/** @internal */
	async keepName(id: string, read: Read, entry: LogEntry): Promise<void> {
		const m = read.name;
		if (!m) return;
		const rec = await this.rec(id);
		if (rec.peer !== null) {
			// A group name means nothing in a direct conversation: a message shown as unreadable.
			entry.kind = 'unsupported';
			entry.text = WORDS.unsupported;
			read.hidden = false;
			return;
		}
		const at = m.kind === 'sync' ? m.at : entry.seq;
		const by = m.kind === 'sync' ? m.by : entry.user;
		const stale = m.kind === 'sync' && at < rec.nameAt && rec.nameBy === this.userId && !!rec.name;
		await this.update(id, (r) => {
			takeName(r, m.name, at, by);
			if (stale && !r.outbox.some((e) => e.control?.kind === 'sync'))
				r.outbox.push({
					id: hex32(),
					text: '',
					ts: this.now(),
					ct: null,
					state: 'new',
					tries: 0,
					control: { kind: 'sync' }
				});
		});
	}

	private async ingestApplication(id: string, env: Envelope): Promise<'ok' | 'stop' | 'refuse'> {
		let message = env;
		for (let attempt = 0; attempt < 4; attempt++) {
			try {
				// The module deletes a message's key as it reads it, so what it read is written, with
				// the place reached, before the state that no longer holds the key is saved. A page
				// that goes away in between (a reload, a tab closed) leaves a message the next page
				// reads from the same place; written the other way round it left a message that
				// could never be read again.
				const res = await this.withClient(
					(c) =>
						JSON.parse(
							c.process(message.mls_message, '[]', '[]', '[]', '{}', this.nowMs())
						) as Processed,
					async (r) => {
						if (r.kind !== 'application') return;
						const read = readPlain(r.plaintext, env.seq, r.sender.user_id);
						const entry = read.entry;
						entry.own = r.sender.user_id === this.userId;
						await this.keepName(id, read, entry);
						await this.appendLog(id, read.hidden ? [] : [entry], env.seq);
					},
					true
				);
				if (res.kind === 'evicted') {
					await this.closeConversation(id, 'evicted', true);
					return 'stop';
				}
				await this.advance(id, env.seq);
				return 'ok';
			} catch (e) {
				// A failure of the store is not a failure of the message: nothing is logged as unreadable
				// and the place stays, so the message is read again when the store works.
				if (e instanceof ChatError || e instanceof ChatStoreError) throw e;
				const kind = mlsKind(e);
				if (kind === 'not_accepted') {
					await this.advance(id, env.seq);
					return 'ok';
				}
				if (kind === 'input' && attempt < 3) {
					message = await this.refetch(id, env);
					continue;
				}
				// A codec failure or an untrusted sender is refused at once, never retried.
				if (kind === 'codec' || kind === 'untrusted') {
					await this.warn(id, 'refused');
					return 'refuse';
				}
				break;
			}
		}
		// A message sent at an epoch before this device joined, which the server can deliver just
		// after the commit that added it, is skipped without a word and acknowledged.
		// The envelope's epoch is the server's word and is used only when it is a whole number.
		const stated = Number.isSafeInteger(env.epoch) && env.epoch >= 0;
		if (stated && env.epoch < (await this.rec(id)).joinEpoch) {
			await this.advance(id, env.seq);
			return 'ok';
		}
		// A message of an epoch this device never reached: its commit was written as read and the page
		// went away before the state was saved. The device has missed the commit and asks to rejoin;
		// it does not show every message after it as unreadable.
		if (stated && (await this.behind(id, env))) {
			await this.warn(id, 'refused');
			return 'refuse';
		}
		// A message this device cannot read stays visible as such; the conversation goes on.
		await this.appendLog(id, [
			{
				seq: env.seq,
				id: `seq${env.seq}`,
				user: null,
				ts: Date.parse(env.created_at) || this.now(),
				own: false,
				kind: 'unreadable',
				text: WORDS.unreadable
			}
		]);
		await this.advance(id, env.seq);
		return 'ok';
	}

	// Whether the saved state is at an earlier epoch than the one this device's record says it
	// has seen. Never so while the state is saved before the record; a device that finds it so
	// must not encrypt in that group.
	private async stateBehindRecord(rec: ConvRecord): Promise<boolean> {
		if (!rec.groupId) return false;
		const reached = await this.peek((c) => epochOf(c, rec.groupId!)).catch(() => null);
		return reached !== null && reached < rec.epoch;
	}

	// Whether the saved state is at an earlier epoch than the message's.
	private async behind(id: string, env: Envelope): Promise<boolean> {
		const rec = await this.rec(id);
		if (!rec.groupId) return false;
		try {
			return env.epoch > Number(await this.peek((c) => c.epoch(rec.groupId!)));
		} catch (e) {
			if (e instanceof ChatStoreError) throw e;
			return false;
		}
	}

	// The users who own the devices a commit declares as adds.
	private async usersOfAdds(id: string, adds: string[]): Promise<string[]> {
		if (adds.length === 0) return [];
		const view = await this.view(id);
		if (!view) return [];
		// The view names no devices: the adds are looked up through every member's directory.
		return view.members.map((m) => m.user.id);
	}

	private async ingestCommit(
		id: string,
		env: Envelope,
		directoriesAhead: Directory[]
	): Promise<'ok' | 'stop' | 'refuse'> {
		let message = env;
		const group = (await this.rec(id)).groupId;
		for (let attempt = 0; attempt < 4; attempt++) {
			const adds = message.declared?.adds ?? [];
			const removes = message.declared?.removes ?? [];
			// The first try uses what was fetched before the lock was taken.
			const directories =
				attempt === 0
					? directoriesAhead
					: await this.directories([...(await this.usersOfAdds(id, adds))]);
			const pins = await readPins(this.store);
			const digest = await digestOf(message.mls_message);
			try {
				// The state is saved first and the epoch reached and the place after it, as before
				// Revision 69: a page that goes away between the two leaves the state ahead of the
				// place, never the place ahead of the state (a device that sends at an epoch older
				// than its own record says is a device that was removed and can still read, THREAT-MODEL
				// 7.1). The commit then comes again, and it was applied only if its digest is in the
				// list saved with the state; the epoch in the envelope is the server's word and is not
				// looked at. A commit that is not in the list is processed, and refused if that fails.
				const res = await this.withClient(
					(c, applied) => {
						if (group && applied.has(group, digest))
							return { kind: 'applied', epoch: epochOf(c, group) ?? 0 } as const;
						const out = JSON.parse(
							c.process(
								message.mls_message,
								JSON.stringify(adds),
								JSON.stringify(removes),
								JSON.stringify(directories),
								JSON.stringify(pins),
								this.nowMs()
							)
						) as Processed;
						if (group && out.kind === 'commit') applied.add(group, digest);
						return out;
					},
					undefined,
					true
				);
				// The module takes the group from the message. A commit of a group that is not this
				// conversation's is not one of ours, whatever the envelope says.
				if ('group_id' in res && group && res.group_id !== group) {
					await this.warn(id, 'refused');
					return 'refuse';
				}
				if (res.kind === 'own') {
					await this.mergeOwn(id);
				} else if (res.kind === 'evicted') {
					// The group is gone locally. The device does not rejoin by itself.
					await this.closeConversation(id, 'evicted', true);
					return 'stop';
				} else if (res.kind === 'commit') {
					await this.update(id, (r) => (r.epoch = res.epoch));
				} else if (res.kind === 'applied') {
					await this.update(id, (r) => (r.epoch = Math.max(r.epoch, res.epoch)));
				}
				await this.advance(id, env.seq);
				return 'ok';
			} catch (e) {
				// A failure of the store is not a failure of the message: nothing is logged as unreadable
				// and the place stays, so the message is read again when the store works.
				if (e instanceof ChatError || e instanceof ChatStoreError) throw e;
				const kind = mlsKind(e);
				if (kind === 'not_accepted') {
					await this.advance(id, env.seq);
					return 'ok';
				}
				if (kind === 'input' && attempt < 3) {
					message = await this.refetch(id, env);
					continue;
				}
				// Untrusted, State and anything else on a commit: this device did not apply what the
				// others applied, so it warns, stops sending and asks to rejoin.
				await this.warn(id, 'refused');
				return 'refuse';
			}
		}
		await this.warn(id, 'refused');
		return 'refuse';
	}

	// The echo of this device's own commit: merge it if it is still pending. A State from the
	// merge means the commit lost the race to one received first.
	private async mergeOwn(id: string): Promise<void> {
		const rec = await this.rec(id);
		if (!rec.groupId || !rec.pendingCommit) return;
		try {
			await this.withClient((c) => c.merge_pending_commit(rec.groupId!), undefined, true);
		} catch (e) {
			if (mlsKind(e) !== 'state') throw e;
			await this.withClient((c) => c.clear_pending_commit(rec.groupId!), undefined, true);
		}
		const epoch = Number(await this.peek((c) => c.epoch(rec.groupId!)));
		await this.update(id, (r) => {
			r.pendingCommit = null;
			r.epoch = epoch;
			syncAfterAdd(r, rec.pendingCommit!);
		});
	}

	// ------------------------------------------------------ warnings, rejoin

	private async forgetOldGroup(id: string): Promise<void> {
		const rec = await this.rec(id);
		if (rec.groupId) {
			try {
				await this.withClient((c) => c.forget_group(rec.groupId!));
			} catch (e) {
				if (mlsKind(e) !== 'unknown_group') throw e;
			}
		}
		await this.update(id, (r) => {
			r.groupId = null;
			r.rejoin = 'none';
			r.warning = null;
			r.asks = 0;
			r.stuck = false;
			r.pendingCommit = null;
		});
	}

	// The admin of a group whose rejoins went unanswered starts its encryption again: the
	// conversation keeps its id and members, gets a new group at epoch 0, and the adds the server
	// pre-claimed for this device are performed at once.
	restartGroup(id: string): Promise<void> {
		return this.run(async () => {
			const view = await this.view(id);
			if (!view || view.is_direct || view.admin_user_id !== this.userId)
				throw new ChatError('denied');
			const group = await this.withClient((c) => c.create_group());
			let out: ConversationView;
			try {
				out = await this.reopenOnce(id, group);
			} catch (e) {
				await this.forgetFresh(group);
				if (e instanceof ApiFailure && e.status === 404) throw new ChatError('denied');
				throw e;
			}
			const old = await this.rec(id);
			if (old.groupId && old.groupId !== group) await this.forgetOldGroup(id);
			await this.update(id, (r) => {
				r.groupId = group;
				r.lastSeq = out.last_seq;
				r.epoch = 0;
				r.joinEpoch = 0;
				r.closed = null;
				r.rejoin = 'none';
				r.warning = null;
				r.pendingCommit = null;
				r.asks = 0;
				r.stuck = false;
			});
			await this.performPendingAddsLocked();
			this.changed(null);
		});
	}

	// The group restart. A 409 means a member joined meanwhile: it is asked once more.
	private async reopenOnce(id: string, group: string): Promise<ConversationView> {
		const ask = () =>
			this.http<ConversationView>('POST', `/conversations/${id}/reopen`, {
				device_id: this.deviceId,
				group_id: group
			});
		try {
			return await ask();
		} catch (e) {
			if (e instanceof ApiFailure && e.status === 409) return ask();
			throw e;
		}
	}

	// A commit or a Welcome was refused, or messages are missing: the warning stops sending in the
	// conversation until the user acknowledges it, and the device asks to rejoin.
	/** @internal */
	async refuse(id: string, kind: ConvWarning['kind']): Promise<void> {
		await this.warn(id, kind);
		await this.requestRejoin(id);
	}

	// The warning alone, which stops sending: the part of a refusal that needs no network.
	/** @internal */
	async warn(id: string, kind: ConvWarning['kind']): Promise<void> {
		await this.update(id, (r) => {
			r.warning = { kind, at: this.now(), acked: false };
		});
	}

	// Asks the server to add this device again. Automatic asks are capped at RESTART_AFTER per
	// group, with a wait between them; a manual one (the user's Try again) ignores both.
	/** @internal */
	async requestRejoin(id: string, manual = false, onlyPending = false): Promise<void> {
		// One ask at a time across the tabs of this device: a tab that waited for the lock reads the
		// count and the time of the ask the other made, and is not due to make another. A caller
		// that acts on a rejoin it saw waiting (`onlyPending`) asks only if the saved record still
		// says so: the other tab may have rejoined while this one waited.
		return this.locked(() => this.requestRejoinHeld(id, manual, onlyPending));
	}

	private async requestRejoinHeld(
		id: string,
		manual: boolean,
		onlyPending: boolean
	): Promise<void> {
		if (onlyPending) {
			const now = await this.rec(id);
			if (now.closed || now.rejoin === 'none') return;
		}
		const view = await this.view(id);
		// While removals wait to be committed, a rejoin would only be refused: wait for them.
		if (view && view.pending_removals.length > 0) {
			await this.update(id, (r) => (r.rejoin = 'refused'));
			return;
		}
		const rec = await this.rec(id);
		const due =
			manual ||
			(rec.asks < RESTART_AFTER && this.now() - rec.askedAt >= (ASK_WAIT_MS[rec.asks] ?? 0));
		if (!due) {
			await this.update(id, (r) => {
				r.rejoin = 'requested';
				r.stuck = r.asks >= RESTART_AFTER;
			});
			// An ask that arrives inside the wait is not lost: it is made when the wait ends, with
			// or without a sync, and with or without a group.
			if (rec.asks < RESTART_AFTER)
				this.askWhenDue(id, (ASK_WAIT_MS[rec.asks] ?? 0) - (this.now() - rec.askedAt));
			return;
		}
		// The ask is counted before it is made, so a failing server cannot be asked without end.
		await this.update(id, (r) => {
			r.asks += 1;
			r.askedAt = this.now();
			r.stuck = r.asks >= RESTART_AFTER;
		});
		try {
			await this.http<void>('POST', `/conversations/${id}/rejoin`, { device_id: this.deviceId });
			await this.update(id, (r) => (r.rejoin = 'requested'));
		} catch (e) {
			if (e instanceof ChatError) throw e;
			await this.update(id, (r) => (r.rejoin = 'refused'));
		}
	}

	// One timer for each conversation whose ask waits for its turn; it ends with the chat.
	private readonly pendingAsks = new Set<string>();
	private askWhenDue(id: string, ms: number): void {
		if (this.pendingAsks.has(id)) return;
		this.pendingAsks.add(id);
		this.later(Math.max(ms, 0), () => {
			this.pendingAsks.delete(id);
			void this.run(async () => {
				const rec = await this.rec(id);
				if (rec.closed || (rec.rejoin !== 'requested' && rec.rejoin !== 'refused')) return;
				await this.requestRejoin(id, false, true);
			}).catch(() => {});
		});
	}

	// A stuck conversation, for a member who is not its admin: one more ask for each press.
	tryAgain(id: string): Promise<void> {
		return this.run(async () => {
			const rec = await this.rec(id);
			if (!rec.stuck || rec.closed) return;
			await this.requestRejoin(id, true);
		});
	}

	acknowledgeWarning(id: string): Promise<void> {
		return this.run(async () => {
			await this.update(id, (r) => {
				if (r.warning) r.warning.acked = true;
			});
		});
	}

	/** @internal */
	async closeConversation(
		id: string,
		why: NonNullable<ConvRecord['closed']>,
		locked = false
	): Promise<void> {
		const rec = await this.rec(id);
		if (rec.groupId) {
			try {
				await this.withClient((c) => c.forget_group(rec.groupId!), undefined, locked);
			} catch (e) {
				// Already gone.
				if (mlsKind(e) !== 'unknown_group') throw e;
			}
		}
		await this.update(id, (r) => {
			r.groupId = null;
			r.closed = why;
			r.rejoin = 'none';
			r.pendingCommit = null;
			r.outbox = [];
		});
	}

	// ------------------------------------------------------------ membership

	accept(id: string): Promise<void> {
		return this.run(async () => {
			await this.http<void>('POST', `/conversations/${id}/accept`, {});
			await this.catchUpLocked(id);
			this.changed(null);
		});
	}

	decline(id: string): Promise<void> {
		return this.run(async () => {
			await this.http<void>('POST', `/conversations/${id}/decline`, {});
			await this.closeConversation(id, 'declined');
			this.changed(null);
		});
	}

	leave(id: string): Promise<void> {
		return this.run(async () => {
			await this.http<void>('POST', `/conversations/${id}/leave`, {});
			await this.closeConversation(id, 'left');
			this.changed(null);
		});
	}

	removeMember(id: string, userId: string): Promise<void> {
		return this.run(async () => {
			await this.http<void>('POST', `/conversations/${id}/members/${userId}/remove`, {});
			await this.commitRemovalsLocked(id);
		});
	}

	// Key packages for one user, with the directory the server shows them.
	private async claim(userId: string): Promise<{
		directory: Directory;
		kps: { user_id: string; device_id: string; key_package: string }[];
	} | null> {
		try {
			const out = await this.http<{
				directory: Directory;
				packages: { device_id: string; key_package: string }[];
			}>('POST', `/users/${userId}/key-packages/claim`, {});
			return {
				directory: out.directory,
				kps: out.packages.map((p) => ({
					user_id: userId,
					device_id: p.device_id,
					key_package: p.key_package
				}))
			};
		} catch (e) {
			if (e instanceof ApiFailure && e.status === 404) return null;
			throw e;
		}
	}

	// The packages and directories an add of these users needs, the user's own other devices
	// included. Nothing is claimed for a user the block rules hide.
	private async prepareAdds(users: string[]) {
		const listed = await this.assertGate(users);
		const kps: { user_id: string; device_id: string; key_package: string }[] = [];
		const directories: Directory[] = [];
		for (const u of users) {
			// The directory answers 200 with no device for a user who has an identity and no device
			// the server lists, and the claim then answers its one 404 like any refusal. So the
			// directory tells the two apart: no listed device is "no device", whatever the claim says.
			if (listed.find((d) => d.user_id === u)?.devices.length === 0)
				throw new ChatError('no_devices', [u]);
			const claimed = await this.claim(u);
			// The directory listed devices, so the claim's 404 is the server's refusal (blocked, a
			// minor, a new account that is not followed both ways) and says nothing else; a claim
			// that came back with no package at all is a user whose devices have none to give.
			if (!claimed) throw new ChatError('denied', [u]);
			if (claimed.kps.length === 0) throw new ChatError('no_devices', [u]);
			kps.push(...claimed.kps);
			directories.push(claimed.directory);
		}
		const own = await this.claim(this.userId);
		if (own && own.kps.length) {
			kps.push(...own.kps);
			directories.push(own.directory);
		}
		// The pins of the claimed directories: what a claim shows must still equal the pin.
		const others = directories.filter((d) => d.user_id !== this.userId);
		if (others.length) await updatePins(this.store, others, this.module);
		return { kps, directories };
	}

	private addBuilder(kps: unknown[], directories: Directory[]) {
		return (c: ChatClient, group: string, pins: string) =>
			c.add_devices(group, JSON.stringify(kps), JSON.stringify(directories), pins, this.nowMs());
	}

	// Starts a conversation with these users: a direct one that exists is opened, one that was
	// left, declined or removed is reopened with the same id (DESIGN 4.10.6). A group may be named:
	// the name is checked before anything is made and is sent as the first message of the group,
	// sealed like any other, never as a field of the request.
	start(
		userIds: string[],
		names: Record<string, string> = {},
		groupName: string | null = null
	): Promise<{ id: string; reopened: boolean }> {
		return this.run(async () => {
			if (userIds.length === 0 || userIds.length > 63) throw new ChatError('denied');
			const direct = userIds.length === 1;
			const named = direct ? null : checkName(groupName ?? '');
			const prepared = await this.prepareAdds(userIds);
			const group = await this.withClient((c) => c.create_group());
			const send = {
				device_id: this.deviceId,
				member_user_ids: userIds,
				group_id: group,
				is_direct: direct
			};
			let view: ConversationView;
			let reopened = false;
			try {
				view = await this.http<ConversationView>('POST', '/conversations', send);
			} catch (e) {
				if (!(e instanceof ApiFailure) || e.status !== 409 || !direct) {
					await this.forgetFresh(group);
					throw e;
				}
				const existing = e.extra?.conversation as ConversationView | undefined;
				if (existing) {
					await this.forgetFresh(group);
					return { id: existing.id, reopened: false };
				}
				const closedId = String(e.extra?.conversation_id ?? '');
				if (!closedId) {
					await this.forgetFresh(group);
					throw e;
				}
				try {
					view = await this.http<ConversationView>('POST', `/conversations/${closedId}/reopen`, {
						device_id: this.deviceId,
						group_id: group
					});
				} catch (reopen) {
					await this.forgetFresh(group);
					if (reopen instanceof ApiFailure && reopen.status === 404) throw new ChatError('denied');
					throw reopen;
				}
				reopened = true;
			}
			await this.finishAdds(view, group, userIds[0], names[userIds[0]] ?? null, direct, prepared);
			if (named) {
				try {
					await queueRename(this, view.id, named);
				} catch (e) {
					// The group exists and can be named from its screen; one that is closed ends here.
					if (e instanceof ChatError && e.kind === 'closed') throw e;
				}
			}
			return { id: view.id, reopened };
		});
	}

	// Starts a closed direct conversation again from its own screen.
	reopen(id: string): Promise<{ id: string; reopened: boolean }> {
		return this.run(async () => {
			const rec = await this.rec(id);
			if (!rec.peer) throw new ChatError('denied');
			const prepared = await this.prepareAdds([rec.peer]);
			const group = await this.withClient((c) => c.create_group());
			let view: ConversationView;
			try {
				view = await this.http<ConversationView>('POST', `/conversations/${id}/reopen`, {
					device_id: this.deviceId,
					group_id: group
				});
			} catch (e) {
				await this.forgetFresh(group);
				if (e instanceof ApiFailure && e.status === 404) throw new ChatError('denied');
				throw e;
			}
			await this.finishAdds(view, group, rec.peer, rec.peerName, true, prepared);
			return { id, reopened: true };
		});
	}

	private async forgetFresh(group: string): Promise<void> {
		try {
			await this.withClient((c) => c.forget_group(group));
		} catch {
			// Nothing to forget.
		}
	}

	private async finishAdds(
		view: ConversationView,
		group: string,
		peer: string,
		peerName: string | null,
		direct: boolean,
		prepared: { kps: unknown[]; directories: Directory[] }
	): Promise<void> {
		await this.update(view.id, (r) => {
			r.groupId = group;
			r.lastSeq = view.last_seq;
			r.epoch = 0;
			r.closed = null;
			r.rejoin = 'none';
			r.warning = null;
			r.asks = 0;
			r.stuck = false;
			r.pendingCommit = null;
			r.peer = direct ? peer : null;
			r.peerName = direct ? peerName : null;
		});
		const build = this.addBuilder(prepared.kps, prepared.directories);
		const result = await ownCommit(this, view.id, build, { fresh: true });
		if (result.state === 'refused') throw new ChatError('refused');
		this.changed(null);
	}

	addMembers(id: string, userIds: string[]): Promise<void> {
		return this.run(async () => {
			const prepared = await this.prepareAdds(userIds);
			await this.http<void>('POST', `/conversations/${id}/members`, {
				device_id: this.deviceId,
				user_ids: userIds
			});
			const result = await ownCommit(this, id, this.addBuilder(prepared.kps, prepared.directories));
			if (result.state === 'refused') throw new ChatError('refused');
			await this.flushControls(id);
		});
	}

	// Names the group, or takes its name away with an empty one. Any member who can send may.
	rename(id: string, raw: string): Promise<SendOutcome> {
		return this.run(async () => {
			const name = checkName(raw);
			const rec = await this.rec(id);
			if (rec.peer !== null || (await this.view(id))?.is_direct) throw new ChatError('denied');
			return renameLocked(this, id, name);
		});
	}

	// Sends the group name messages that wait in the outbox: the name said again after an add, a
	// rename that went unanswered. Nothing here may stop the operation it follows.
	/** @internal */
	async flushControls(id: string): Promise<void> {
		try {
			await flushControls(this, id);
		} catch (e) {
			if (e instanceof ChatError && e.kind === 'closed') throw e;
		}
	}

	// Removal commits: any member device commits the removals the server lists, and the server
	// holds application messages back until it does (DESIGN 4.10.4 step 4).
	/** @internal */
	async commitRemovalsLocked(id: string, ids?: string[]): Promise<boolean> {
		const rec = await this.rec(id);
		if (!rec.groupId || rec.closed) return false;
		if (!(await this.accepted(id))) return false;
		const wanted = ids ?? (await this.view(id))?.pending_removals ?? [];
		if (wanted.length === 0) return false;
		const result = await ownCommit(this, id, (c, group) => {
			const members = JSON.parse(c.members(group)) as { user_id: string; device_id: string }[];
			const targets = members
				.filter((m) => wanted.includes(m.device_id) && m.device_id !== this.deviceId)
				.map((m) => ({ user_id: m.user_id, device_id: m.device_id }));
			if (targets.length === 0) throw new NothingToDo();
			return c.remove_devices(group, JSON.stringify(targets));
		});
		return result.state === 'landed' && result.seq !== 0;
	}

	// ------------------------------------------------- pending adds, rejoins

	private async performPendingAddsLocked(): Promise<void> {
		const adds = await this.http<PendingAdd[]>('GET', `/devices/${this.deviceId}/pending-adds`);
		for (const a of adds) {
			if (a.claimed_by && a.claimed_by !== this.deviceId) continue;
			try {
				await this.performAdd(a);
			} catch (e) {
				if (e instanceof ChatError && e.kind === 'closed') throw e;
			}
		}
	}

	// A claim that answered 404 is tried again after 2 s, 10 s and 30 s, then waits for the next
	// sync, which starts the count again.
	private claimRetries = new Map<string, number>();
	private retryClaim(a: PendingAdd): void {
		const key = `${a.conversation_id}:${a.device_id}`;
		const n = this.claimRetries.get(key) ?? 0;
		if (n >= CLAIM_RETRY_MS.length) return;
		this.claimRetries.set(key, n + 1);
		this.later(CLAIM_RETRY_MS[n], () => void this.pendingAdds().catch(() => {}));
	}

	private async performAdd(a: PendingAdd): Promise<void> {
		const id = a.conversation_id;
		const rec = await this.rec(id);
		if (!rec.groupId || rec.closed || rec.rejoin !== 'none') return;
		if (!(await this.accepted(id))) return;
		const ownDevice = a.user_id === this.userId;
		// While the own key is in question nothing is claimed for anyone.
		if (this.io.ownKeyWarning?.()) return;
		if (!ownDevice) {
			// An unconfirmed change of the contact's key, or a key being rotated, stops the add.
			const { blocked } = await this.gate([a.user_id]);
			if (blocked.length) return;
		} else {
			const own = await ownDirectory(this.userId);
			if (!own || own.rotation_due) return;
		}
		let claim: { directory: Directory; key_package: string; readd: boolean };
		try {
			claim = await this.http('POST', `/conversations/${id}/pending-adds/${a.device_id}/claim`, {
				claimer_device_id: this.deviceId
			});
		} catch (e) {
			// Another device holds the claim, or the add is gone. A 404 can also be an add that
			// arrived before the new device's key packages did: it is tried again soon.
			if (e instanceof ApiFailure && e.status === 404) this.retryClaim(a);
			if (e instanceof ApiFailure && (e.status === 409 || e.status === 404)) return;
			throw e;
		}
		if (!ownDevice) await updatePins(this.store, [claim.directory], this.module);
		const dev: Dev = { user_id: a.user_id, device_id: a.device_id };
		await ownCommit(this, id, (c, group, pins) =>
			claim.readd
				? c.readd_device(
						group,
						JSON.stringify(dev),
						claim.key_package,
						JSON.stringify([claim.directory]),
						pins,
						this.nowMs()
					)
				: c.add_devices(
						group,
						JSON.stringify([{ ...dev, key_package: claim.key_package }]),
						JSON.stringify([claim.directory]),
						pins,
						this.nowMs()
					)
		);
		await this.flushControls(id);
	}

	// The whole resync over REST: the correctness path, whatever the socket did (DESIGN 4.5.1).
	sync(): Promise<void> {
		return this.run(async () => {
			this.claimRetries.clear();
			await this.guarded(() => this.joinWelcomesLocked());
			await this.guarded(() => this.performPendingAddsLocked());
			const views = await this.views();
			for (const v of views) {
				await this.guarded(async () => {
					let rec = await this.rec(v.id);
					// A new group id in the view: the old group is gone here, the new one's Welcome
					// is waited for, and the old one is never rejoined.
					if (rec.groupId && v.group_id !== rec.groupId && !rec.pendingCommit)
						await this.forgetOldGroup(v.id);
					rec = await this.rec(v.id);
					if (rec.pendingCommit) await this.locked(() => resumeCommit(this, v.id));
					rec = await this.rec(v.id);
					if (rec.closed) return;
					// A device waiting to rejoin is driven with or without a group: it asks again
					// when the wait has passed, up to the cap, and then it is stuck.
					if (rec.rejoin === 'requested') await this.requestRejoin(v.id, false, true);
					if (rec.rejoin === 'refused' && v.pending_removals.length === 0)
						await this.requestRejoin(v.id, false, true);
					if (!rec.groupId) return;
					// A record that says an epoch the saved state has not reached is not trusted to
					// send: the device asks to rejoin before it does anything in the group.
					// Read again under the lock: another tab may have rejoined since the record was read.
					if (rec.rejoin === 'none' && (await this.refuseIfBehind(v.id))) return;
					if (v.pending_removals.length > 0 && rec.rejoin === 'none')
						await this.commitRemovalsLocked(v.id, v.pending_removals);
					if (rec.rejoin === 'none') {
						await this.catchUpLocked(v.id);
						await this.flushControls(v.id);
					}
				});
			}
			this.changed(null);
		});
	}

	private refuseIfBehind(id: string): Promise<boolean> {
		return this.locked(async () => {
			const rec = await this.rec(id);
			if (rec.closed || rec.rejoin !== 'none' || !(await this.stateBehindRecord(rec))) return false;
			await this.refuse(id, 'refused');
			return true;
		});
	}

	private async guarded(fn: () => Promise<unknown>): Promise<void> {
		try {
			await fn();
		} catch (e) {
			if (e instanceof ChatError && e.kind === 'closed') throw e;
			// One conversation failing leaves the others their turn.
		}
	}

	// The frames of the socket, each over the same operations.
	catchUp(id: string): Promise<void> {
		return this.run(async () => {
			await this.catchUpLocked(id);
			await this.flushControls(id);
		});
	}
	joinWelcomes(): Promise<void> {
		return this.run(() => this.joinWelcomesLocked());
	}
	pendingAdds(): Promise<void> {
		return this.run(() => this.performPendingAddsLocked());
	}
	removals(id: string, ids: string[]): Promise<boolean> {
		return this.run(() => this.commitRemovalsLocked(id, ids));
	}
	// A pushed envelope that is the next one is handled at once; any other means a fetch.
	push(env: Envelope): Promise<void> {
		return this.run(async () => {
			const rec = await this.rec(env.conversation_id);
			if (rec.groupId && !rec.closed && rec.rejoin === 'none' && env.seq === rec.lastSeq + 1) {
				if ((await this.ingest(env.conversation_id, env)) === 'ok')
					await this.ackLocked(env.conversation_id);
				await this.flushControls(env.conversation_id);
				return;
			}
			await this.catchUpLocked(env.conversation_id);
			await this.flushControls(env.conversation_id);
		});
	}

	// ----------------------------------------------------------- the thread

	async thread(id: string, count = 50) {
		// A read of the conversation that cannot reach the server does not stop the thread: what is
		// drawn comes from the saved record and log, so every tab of the profile says the same about
		// a rejoin that waits, whichever tab asked. The failure is told only when the saved state
		// says nothing is wrong (`unreachable`), as a sentence of its own.
		let offline = false;
		const [view, rec, log] = await Promise.all([
			this.view(id).catch((e: unknown) => {
				if (e instanceof ApiFailure && e.status !== 404) {
					offline = true;
					return null;
				}
				throw e;
			}),
			this.rec(id),
			this.readLog(id, count)
		]);
		const others = (view?.members ?? [])
			.filter((m) => m.user.id !== this.userId && ['accepted', 'requested'].includes(m.state))
			.map((m) => m.user.id);
		const changes = await readContactChanges(this.store);
		const learned = await this.learnPeople(id, view, rec);
		return {
			view,
			offline,
			unreachable: offline && rec.rejoin === 'none' && !rec.stuck && !rec.closed,
			// The server lists a conversation only for a user who is in it, and answers 404 alike for one
			// the user was removed from, left on another device or never joined; a record that holds a
			// group says this device was in it.
			formerMember: !view && !offline && !rec.closed && rec.groupId !== null,
			canRestart: !!view && !view.is_direct && view.admin_user_id === this.userId,
			rec: view?.my_state === 'requested' ? { ...learned, last: null } : learned,
			// A request shows no text before it is accepted.
			entries: view?.my_state === 'requested' ? [] : log.entries,
			more: view?.my_state === 'requested' ? false : log.more,
			changes: Object.fromEntries(others.filter((u) => changes[u]).map((u) => [u, changes[u]])),
			statement: await statementNeeded(this.store)
		};
	}

	// What a group's thread remembers of its people, from the list the server just gave: each
	// member's name, and the time a member was first seen gone (cleared if they are back). Written
	// only when something changed. A member the server stops listing keeps the name known.
	private async learnPeople(
		id: string,
		view: ConversationView | null,
		rec: ConvRecord
	): Promise<ConvRecord> {
		if (!view || view.is_direct || view.my_state === 'requested' || rec.closed) return rec;
		const known = { ...rec.known };
		const goneAt = { ...rec.goneAt };
		let changed = false;
		for (const m of view.members) {
			const name = m.user.display_name.trim() || m.user.username;
			if (known[m.user.id] !== name) {
				known[m.user.id] = name;
				changed = true;
			}
			const out = m.state === 'left' || m.state === 'removed';
			if (out && goneAt[m.user.id] === undefined) {
				goneAt[m.user.id] = this.now();
				changed = true;
			} else if (!out && m.state !== 'declined' && goneAt[m.user.id] !== undefined) {
				delete goneAt[m.user.id];
				changed = true;
			}
		}
		if (!changed) return rec;
		return this.update(id, (r) => {
			r.known = known;
			r.goneAt = goneAt;
		});
	}

	// The entry is written at once, in the order the messages were typed, and shows as pending
	// whatever this chat is waiting for; the send takes its turn after the operations before it.
	private enqueued: Promise<unknown> = Promise.resolve();
	async send(id: string, text: string): Promise<SendOutcome> {
		const queued = this.enqueued.then(() => enqueueText(this, id, text));
		this.enqueued = queued.catch(() => undefined);
		const entryId = await queued;
		return this.run(() => sendQueued(this, id, entryId));
	}

	// The sn-mls module this chat runs on, seen through its stream calls.
	async streamModule(): Promise<StreamModule> {
		return (await this.module()) as unknown as StreamModule;
	}

	// Seals, uploads and sends one file; the screen calls this and not `run`, as an upload takes
	// long and the chat keeps working meanwhile.
	sendFile(
		mod: StreamModule,
		id: string,
		input: SendInput,
		opts?: { signal?: AbortSignal; onProgress?: (fraction: number) => void }
	) {
		return sendAttachmentSaid(this, mod, id, input, opts);
	}

	// The checks that stand before a message, so an attachment is not sealed and uploaded for a
	// chat that would refuse it.
	canSend(id: string) {
		return this.run(() => this.assertCanSend(id));
	}

	sendAttachment(id: string, ref: AttachmentRef) {
		return this.run(() => sendAttachmentLocked(this, id, ref));
	}

	resend(id: string, entryId: string) {
		return this.run(() => attemptSend(this, id, entryId));
	}

	// Only an accepted member sends anything: a commit, a removal or a message.
	private async accepted(id: string): Promise<boolean> {
		return (await this.view(id))?.my_state === 'accepted';
	}

	/** @internal Checks every rule that stands before a message in this conversation. */
	async assertCanSend(id: string): Promise<void> {
		const rec = await this.rec(id);
		if (rec.closed) throw new ChatError('closed_conv');
		if (!(await this.accepted(id))) throw new ChatError('not_accepted');
		if (!rec.groupId || rec.rejoin !== 'none') throw new ChatError('rejoining');
		if (rec.warning && !rec.warning.acked) throw new ChatError('warning');
		if (await statementNeeded(this.store)) throw new ChatError('statement');
		if (!rec.firstSent) {
			const view = await this.view(id);
			const others = (view?.members ?? [])
				.filter((m) => m.user.id !== this.userId && ['accepted', 'requested'].includes(m.state))
				.map((m) => m.user.id);
			const { blocked } = await this.gate(others);
			const hold = blocked.filter((b) => b.reason !== 'missing' && b.reason !== 'rotation_due');
			if (hold.length)
				throw new ChatError(
					'blocked',
					hold.map((b) => b.userId),
					hold.map((b) => b.reason)
				);
		}
	}

	// The 60 digits that the user compares with a contact's (R37).
	securityCode(id: string, otherUserId: string): Promise<string> {
		return this.run(async () => {
			const rec = await this.rec(id);
			if (!rec.groupId) throw new ChatError('closed_conv');
			const directories = await this.directories([otherUserId], false);
			const own = await this.directory(this.userId);
			if (own) directories.push(own);
			const pins = await readPins(this.store);
			const digits = await this.peek((c) =>
				c.security_code(
					rec.groupId!,
					this.userId,
					otherUserId,
					JSON.stringify(directories),
					JSON.stringify(pins),
					this.nowMs()
				)
			);
			return groupCode(digits);
		});
	}
}

// A name checked, null for none; a name that breaks the rules is refused with the reason.
function checkName(raw: string): string | null {
	const r = cleanName(raw);
	if (!r.ok) throw new ChatError('bad_name', [], [r.reason]);
	return r.name;
}

const enc = (v: unknown) => new TextEncoder().encode(JSON.stringify(v));

// A decrypted plaintext (DESIGN 4.10.7) read as one entry of the log. A text is kept as text and
// is only ever rendered as text; any other type, or a malformed one, is "unsupported".
type Read = { entry: LogEntry; name?: NameMessage; hidden?: boolean };

function readPlain(b64: string, seq: number, user: string): Read {
	const base = { seq, user, own: false };
	const plain = (entry: LogEntry): Read => ({ entry });
	try {
		const o = JSON.parse(new TextDecoder().decode(fromBase64(b64))) as Record<string, unknown>;
		const id = typeof o.id === 'string' && o.id ? o.id : `seq${seq}`;
		const ts = typeof o.ts === 'number' ? o.ts : 0;
		const named = readNameMessage(o);
		if (named && named !== 'bad') {
			if (named.kind === 'sync')
				return {
					entry: { ...base, id, ts, kind: 'rename', text: named.name },
					name: named,
					hidden: true
				};
			return {
				entry: { ...base, id, ts, kind: 'rename', text: named.name ?? '' },
				name: named
			};
		}
		if (named === 'bad')
			return plain({ ...base, id, ts, kind: 'unsupported', text: WORDS.unsupported });
		if (o.v === 1 && o.type === 'text' && typeof o.text === 'string')
			return plain({ ...base, id, ts, kind: 'text', text: o.text.slice(0, 64_000) });
		if (o.v === 1 && o.type === 'attachment') {
			const attachment = parseAttachment(o);
			if (attachment)
				return plain({
					...base,
					id,
					ts,
					kind: 'attachment',
					text: attachmentLabel(attachment),
					attachment
				});
		}
		return plain({ ...base, id, ts, kind: 'unsupported', text: WORDS.unsupported });
	} catch {
		return plain({
			...base,
			id: `seq${seq}`,
			ts: 0,
			kind: 'unsupported',
			text: WORDS.unsupported
		});
	}
}

export type { CommitOut };

// ------------------------------------------------- one chat per user, at most

let current: { userId: string; chat: Promise<Chat> } | null = null;

// The chat of this user. Another user's chat still open is closed first, and its close awaited,
// so a module level hold of one user never reaches the next.
export async function chatFor(io: ChatIO): Promise<Chat> {
	if (current && current.userId !== io.userId) await closeChat();
	if (!current) {
		const chat = Chat.open(io);
		const entry = { userId: io.userId, chat };
		current = entry;
		chat.catch(() => {
			if (current === entry) current = null;
		});
	}
	return current.chat;
}

export async function closeChat(): Promise<void> {
	const old = current;
	current = null;
	if (!old) return;
	const chat = await old.chat.catch(() => null);
	await chat?.close();
}
