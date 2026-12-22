// Sending (DESIGN 4.10.3, 4.10.4): a text message with a client_msg_id that does not change, so a
// timeout (UNKNOWN) is retried and the server answers with the seq it already gave; and a commit
// of this device's own (an add, a removal, a rejoin), sent and then merged, or cleared when it
// lost the race. Both go through the Chat that owns the store; nothing is kept elsewhere.

import { ApiFailure } from '#lib/api/client.ts';
import type { Chat, ConvRecord, LogEntry, OutboxEntry, PendingCommit } from './conversations.ts';
import type { ChatClient, CommitOut } from './mls.ts';
import { attachmentLabel, attachmentPlain, type AttachmentRef } from './attachments.ts';
import { readPins } from './pins.ts';
import { takeName } from './group_name.ts';
import { ChatError, epochOf, mlsKind } from './warnings.ts';

export const MAX_TEXT = 8000;

export const hex32 = (): string =>
	Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) =>
		b.toString(16).padStart(2, '0')
	).join('');

// DESIGN 4.10.7: the plaintext of a text message.
export function textPlain(id: string, ts: number, text: string): Uint8Array {
	return new TextEncoder().encode(JSON.stringify({ v: 1, type: 'text', id, ts, text }));
}

// A message that names an attachment already uploaded and registered; its outbox entry keeps the
// reference, so a retry sends the same message.
export async function sendAttachmentLocked(
	chat: Chat,
	id: string,
	ref: AttachmentRef
): Promise<SendOutcome> {
	await chat.assertCanSend(id);
	const entry: OutboxEntry = {
		id: hex32(),
		text: attachmentLabel(ref),
		attachment: ref,
		ts: chat.now(),
		ct: null,
		state: 'new',
		tries: 0
	};
	await chat.update(id, (r) => r.outbox.push(entry));
	return attemptSend(chat, id, entry.id);
}

// Thrown by a builder that finds the change already made.
export class NothingToDo extends Error {}

export type SendOutcome =
	{ state: 'sent'; seq: number } | { state: 'unknown' } | { state: 'failed'; status: number };

const unreachable = (e: unknown): boolean =>
	e instanceof ApiFailure && (e.status === 0 || e.status >= 500 || e.status === 429);

// The outbox entry of a typed message, written at once: the screen shows it as pending while an
// operation of this chat that waits for the lock of another tab goes on. Nothing here takes the
// lock or waits on the chat's turn; the checks that stand before a send and the send itself are
// `sendQueued`, in the chat's turn, and a check that fails takes the entry out again.
export async function enqueueText(chat: Chat, id: string, raw: string): Promise<string> {
	const text = raw.replace(/\r\n/g, '\n');
	if (text.trim() === '') throw new ChatError('empty');
	if (text.length > MAX_TEXT) throw new ChatError('too_long');
	const entry: OutboxEntry = {
		id: hex32(),
		text,
		ts: chat.now(),
		ct: null,
		state: 'new',
		tries: 0
	};
	await chat.update(id, (r) => r.outbox.push(entry));
	return entry.id;
}

export async function sendQueued(chat: Chat, id: string, entryId: string): Promise<SendOutcome> {
	try {
		await chat.assertCanSend(id);
	} catch (e) {
		await chat
			.update(id, (r) => (r.outbox = r.outbox.filter((x) => x.id !== entryId)))
			.catch(() => {});
		throw e;
	}
	return attemptSend(chat, id, entryId);
}

// DESIGN 4.10.7: the two group name messages (see group_name.ts).
function controlPlain(e: OutboxEntry): Uint8Array {
	const c = e.control!;
	const body =
		c.kind === 'rename'
			? { v: 1, type: 'group.rename', id: e.id, ts: e.ts, name: c.name }
			: { v: 1, type: 'group.name', id: e.id, ts: e.ts, name: c.name, at: c.at, by: e.text };
	return new TextEncoder().encode(JSON.stringify(body));
}

const plainOf = (e: OutboxEntry): Uint8Array =>
	e.control
		? controlPlain(e)
		: e.attachment
			? attachmentPlain(e.id, e.ts, e.attachment)
			: textPlain(e.id, e.ts, e.text);

// The name said again after this device's own commit added someone: one outbox entry, written in
// the same step that records the commit as landed, so it exists once and survives a reload. Its
// id is the commit's with the last digit moved, so a retry of it is the same message to the
// server. Nothing is queued for a group with no name. What it says is fixed when it is first
// encrypted: the name this device holds then, and the place of the rename that set it.
export function syncAfterAdd(r: ConvRecord, pc: PendingCommit): void {
	if (pc.adds.length === 0 || !r.name || r.peer !== null) return;
	const last = ((parseInt(pc.msgId.slice(-1), 16) + 1) % 16).toString(16);
	const id = pc.msgId.slice(0, -1) + last;
	if (r.outbox.some((e) => e.id === id)) return;
	r.outbox.push({
		id,
		text: '',
		ts: 0,
		ct: null,
		state: 'new',
		tries: 0,
		control: { kind: 'sync' }
	});
}

// The outbox entry of a rename: the name is already checked (null takes the name away).
function renameEntry(chat: Chat, name: string | null): OutboxEntry {
	return {
		id: hex32(),
		text: name ?? '',
		ts: chat.now(),
		ct: null,
		state: 'new',
		tries: 0,
		control: { kind: 'rename', name }
	};
}

// A rename a person asked for. It is sent as a message like any other, so the checks that stand
// before a message stand before it, and it is shown, and kept, once the server has given it its
// place.
export async function renameLocked(
	chat: Chat,
	id: string,
	name: string | null
): Promise<SendOutcome> {
	await chat.assertCanSend(id);
	const entry = renameEntry(chat, name);
	await chat.update(id, (r) => r.outbox.push(entry));
	return attemptSend(chat, id, entry.id);
}

// The name chosen while a group is made: the checks may not pass yet (the encryption note is read
// in the thread, after the group exists), so it waits in the outbox and goes out with the next
// flush that finds them passing.
export async function queueRename(chat: Chat, id: string, name: string): Promise<void> {
	const entry = renameEntry(chat, name);
	await chat.update(id, (r) => r.outbox.push(entry));
	await flushControls(chat, id);
}

// Sends what waits of the group name messages. A sync with no name to say is dropped, and so is
// one that failed for good, as nobody asked for it. A rename waits while a check that stands
// before a message does not pass.
export async function flushControls(chat: Chat, id: string): Promise<void> {
	const rec = await chat.rec(id);
	if (!rec.groupId || rec.closed || rec.rejoin !== 'none' || rec.pendingCommit) return;
	for (const e of rec.outbox.filter((x) => x.control)) {
		const sync = e.control!.kind === 'sync';
		const idle = sync && (e.control as { name?: string }).name === undefined && !rec.name;
		if (idle || e.state === 'failed') {
			await chat.update(id, (r) => (r.outbox = r.outbox.filter((x) => x.id !== e.id)));
			continue;
		}
		try {
			if (!sync) await chat.assertCanSend(id);
			await attemptSend(chat, id, e.id);
		} catch (err) {
			if (err instanceof ChatError && err.kind === 'closed') throw err;
		}
	}
}

// One try of an outbox entry. The ciphertext is made once and kept, so a retry sends the same
// bytes under the same client_msg_id; it is made again only after a removal changed the epoch,
// because a message of the old epoch could still be read by the device that was removed.
export async function attemptSend(chat: Chat, id: string, entryId: string): Promise<SendOutcome> {
	for (let round = 0; round < 4; round++) {
		// The checks of the record and the encrypt are one step under the lock of the state: a send
		// that waited for another tab's refusal reads the record after it, and sees it. Nothing here
		// waits on the network; the refusal, which does, is made after the lock is let go.
		const made = await chat.locked(async () => {
			const rec = await chat.rec(id);
			const entry = rec.outbox.find((e) => e.id === entryId);
			if (!entry) throw new ChatError('closed_conv');
			if (!rec.groupId || rec.closed) throw new ChatError('closed_conv');
			if (rec.rejoin !== 'none') throw new ChatError('rejoining');
			if (rec.warning && !rec.warning.acked) throw new ChatError('warning');
			// A kept ciphertext is good while the epoch it was made at is not below the record's.
			if (entry.ct && entry.ctEpoch !== undefined && entry.ctEpoch >= rec.epoch)
				return { entry, ct: entry.ct };
			const group = rec.groupId;
			// A sync says the name this device holds now, and keeps saying it on a retry.
			if (entry.control?.kind === 'sync' && entry.control.name === undefined) {
				entry.control = { kind: 'sync', name: rec.name ?? '', at: rec.nameAt };
				entry.text = rec.nameBy ?? chat.userId;
			}
			// Never at an epoch older than the one this device's own record says it has seen: a
			// device removed by the commit after it could read what is sent there.
			const out = await chat.withClient(
				(c) => {
					const reached = epochOf(c, group);
					if (reached !== null && reached < rec.epoch) return null;
					return JSON.parse(c.encrypt(group, plainOf(entry))) as {
						mls_message: string;
						epoch: number;
					};
				},
				undefined,
				true
			);
			if (!out) return null;
			await chat.update(id, (r) => {
				const e = r.outbox.find((x) => x.id === entryId);
				if (e) {
					e.ct = out.mls_message;
					e.ctEpoch = out.epoch;
					e.control = entry.control;
					e.text = entry.text;
				}
			});
			return { entry, ct: out.mls_message };
		});
		if (!made) {
			await chat.refuse(id, 'refused');
			throw new ChatError('refused');
		}
		const { entry } = made;
		entry.ct = made.ct;
		try {
			const sent = await chat.http<{ seq: number; epoch: number }>(
				'POST',
				`/conversations/${id}/messages`,
				{
					device_id: chat.deviceId,
					client_msg_id: entry.id,
					mls_message: entry.ct,
					declared: null,
					welcome: null
				}
			);
			if (entry.control) {
				// A name message is never drawn as a pending or a sent message: a rename is a line, and
				// the name is kept at the place the server gave it; a sync is only said.
				if (entry.control.kind === 'rename') {
					const line: LogEntry = {
						seq: sent.seq,
						id: entry.id,
						user: chat.userId,
						ts: entry.ts,
						own: true,
						kind: 'rename',
						text: entry.control.name ?? ''
					};
					await chat.appendLog(id, [line]);
					const name = entry.control.name;
					await chat.update(id, (r) => {
						takeName(r, name, sent.seq, chat.userId);
						r.outbox = r.outbox.filter((x) => x.id !== entryId);
						r.firstSent = true;
					});
				} else
					await chat.update(id, (r) => {
						r.outbox = r.outbox.filter((x) => x.id !== entryId);
					});
				return { state: 'sent', seq: sent.seq };
			}
			const mine: LogEntry = {
				seq: sent.seq,
				id: entry.id,
				user: chat.userId,
				ts: entry.ts,
				own: true,
				kind: entry.attachment ? 'attachment' : 'text',
				text: entry.text,
				...(entry.attachment ? { attachment: entry.attachment } : {})
			};
			await chat.appendLog(id, [mine]);
			await chat.update(id, (r) => {
				r.outbox = r.outbox.filter((x) => x.id !== entryId);
				r.firstSent = true;
			});
			return { state: 'sent', seq: sent.seq };
		} catch (e) {
			if (e instanceof ChatError) throw e;
			if (!(e instanceof ApiFailure)) throw e;
			if (unreachable(e)) {
				// The message may or may not have arrived: UNKNOWN. The same id goes again.
				await chat.update(id, (r) => {
					const x = r.outbox.find((o) => o.id === entryId);
					if (x) {
						x.state = 'unknown';
						x.tries += 1;
					}
				});
				const delay = chat.retryMs[entry.tries];
				if (delay !== undefined)
					chat.later(delay, () => void chat.resend(id, entryId).catch(() => {}));
				return { state: 'unknown' };
			}
			if (e.status === 409 && e.code === 'removal_pending') {
				const ids = Array.isArray(e.extra?.pending_removals)
					? (e.extra!.pending_removals as string[])
					: undefined;
				await chat.commitRemovalsLocked(id, ids);
				// The epoch moved: the message is made again in the new one, under the same id.
				await chat.update(id, (r) => {
					const x = r.outbox.find((o) => o.id === entryId);
					if (x) x.ct = null;
				});
				continue;
			}
			if (e.status === 409) {
				await chat.catchUpLocked(id);
				await chat.update(id, (r) => {
					const x = r.outbox.find((o) => o.id === entryId);
					if (x) x.ct = null;
				});
				continue;
			}
			await chat.update(id, (r) => {
				const x = r.outbox.find((o) => o.id === entryId);
				if (x) x.state = 'failed';
			});
			return { state: 'failed', status: e.status };
		}
	}
	await chat.update(id, (r) => {
		const x = r.outbox.find((o) => o.id === entryId);
		if (x) x.state = 'failed';
	});
	return { state: 'failed', status: 409 };
}

// `seq` is 0 when there was nothing to commit and -1 when the commit landed and only its echo said so.
export type CommitResult =
	| { state: 'landed'; seq: number }
	| { state: 'lost' }
	| { state: 'unknown' }
	| { state: 'refused'; status: number };

// Builds a commit with `build` (which may use one client call), sends it with its declared lists
// and Welcome, and merges it on the 201. A 409 epoch_conflict, or a merge that answers State,
// means another commit won: the pending commit is cleared, the device catches up on the winner and
// builds again, at most four times.
export async function ownCommit(
	chat: Chat,
	id: string,
	build: (c: ChatClient, group: string, pins: string) => string,
	_options: { fresh?: boolean } = {}
): Promise<CommitResult> {
	let tries = 0;
	let mine: string | null = null;
	for (let round = 0; round < 4; round++) {
		// The whole round, the read of the log, the build, the post and the merge, is one step under
		// the lock of the state, and starts from what is saved after the lock is taken. Another tab
		// of this device that builds meanwhile would find this commit pending in the shared state
		// and clear it, and this tab would then merge the other's commit in the place of its own.
		// Nothing here asks to rejoin: a 409 means another tab or device won, and the next round
		// reads what it did and decides again.
		//
		// The lock is held for one request try at most. A try that got no answer lets the lock go,
		// the wait before the next one is outside it, and the next round starts from the saved
		// state, after the tabs that were waiting: the longest another tab waits is one request limit.
		const res = await chat.locked(() => commitRound(chat, id, build, mine));
		if (res === null) {
			mine = null;
			continue;
		}
		if ('retry' in res) {
			mine = res.retry;
			tries += 1;
			if (tries >= COMMIT_TRIES) return { state: 'unknown' };
			await chat.sleep(1_000 * tries);
			// The wait does not count as a lost round.
			round -= 1;
			continue;
		}
		return res;
	}
	throw new ChatError('busy');
}

// Request tries of one commit that gets no answer.
const COMMIT_TRIES = 3;

// A round that must be tried again once the lock was let go and the wait is over: the commit that
// stays pending in the state and the record is sent again, with the same id and the same bytes.
type Round = CommitResult | { retry: string } | null;

// One round of `ownCommit`, with the lock held; null when the commit lost and another round
// should start.
async function commitRound(
	chat: Chat,
	id: string,
	build: (c: ChatClient, group: string, pins: string) => string,
	mine: string | null
): Promise<Round> {
	let rec = await chat.rec(id);
	if (!rec.groupId || rec.closed) throw new ChatError('closed_conv');
	if (rec.rejoin !== 'none') throw new ChatError('rejoining');
	// The commit this call sent in an earlier round and got no answer to is sent again at once,
	// before anything is read: the server answers a repeat of its id with the first result.
	if (mine !== null && rec.pendingCommit?.msgId === mine) {
		const res = await postCommit(chat, id, rec.pendingCommit);
		if (res === 'retry') return { retry: mine };
		return res.state === 'lost' ? null : res;
	}
	await chat.catchUpLocked(id);
	rec = await chat.rec(id);
	if (!rec.groupId || rec.closed) throw new ChatError('closed_conv');
	if (rec.rejoin !== 'none') throw new ChatError('rejoining');
	if (rec.pendingCommit) {
		// A commit left by an earlier call (a page that died, an unknown answer) is sent again or
		// cleared when it lost, and this call builds its own after it.
		const resumed = await resumeCommit(chat, id);
		if (resumed?.state === 'unknown') return resumed;
		rec = await chat.rec(id);
		if (!rec.groupId) throw new ChatError('closed_conv');
	}
	const group = rec.groupId!;
	const pins = JSON.stringify(await readPins(chat.store));
	let out: CommitOut;
	try {
		out = await chat.withClient((c) => JSON.parse(build(c, group, pins)) as CommitOut);
	} catch (e) {
		if (e instanceof NothingToDo) return { state: 'landed', seq: 0 };
		if (mlsKind(e) === 'state') {
			// A commit this client still holds from an earlier try: let it go and build again.
			await chat.withClient((c) => c.clear_pending_commit(group));
			return null;
		}
		throw e;
	}
	const pending: PendingCommit = {
		groupId: group,
		msgId: hex32(),
		commit: out.commit,
		welcome: out.welcome,
		adds: out.added.map((d) => d.device_id),
		removes: out.removed.map((d) => d.device_id),
		epoch: out.epoch
	};
	await chat.update(id, (r) => (r.pendingCommit = pending));
	const res = await postCommit(chat, id, pending);
	if (res === 'retry') return { retry: pending.msgId };
	return res.state === 'lost' ? null : res;
}

// One try to send a commit that is pending, with the same client_msg_id and the same bytes every
// time. 'retry' is a try that got no answer: the commit stays pending and the caller lets the lock
// go before it tries again.
async function postCommit(
	chat: Chat,
	id: string,
	pc: PendingCommit
): Promise<CommitResult | 'retry'> {
	let sent: { seq: number; epoch: number };
	try {
		sent = await chat.http('POST', `/conversations/${id}/messages`, {
			device_id: chat.deviceId,
			client_msg_id: pc.msgId,
			mls_message: pc.commit,
			declared: { adds: pc.adds, removes: pc.removes },
			welcome: pc.welcome
		});
	} catch (e) {
		if (!(e instanceof ApiFailure)) throw e;
		if (e.status === 409 && e.code === 'epoch_conflict') {
			// Another commit won. The server looks for a repeat of a client_msg_id before it checks
			// the epoch and answers a repeat with its first result (sn-chat messaging.rs), so a try
			// of this commit that landed earlier would not come here. The log is read all the same,
			// as it costs nothing: the device's own echo merges the pending commit, a winner's
			// commit drops it.
			await chat.catchUpLocked(id);
			if (!(await chat.rec(id)).pendingCommit) return { state: 'landed', seq: -1 };
			await dropPending(chat, id, pc);
			return { state: 'lost' };
		}
		if (unreachable(e)) return 'retry';
		await dropPending(chat, id, pc);
		return { state: 'refused', status: e.status };
	}
	try {
		await chat.withClient((c) => c.merge_pending_commit(pc.groupId));
	} catch (e) {
		if (mlsKind(e) !== 'state') throw e;
		// Nothing was pending: a commit received first took its place. Ours lost.
		await dropPending(chat, id, pc);
		return { state: 'lost' };
	}
	await chat.update(id, (r) => {
		r.pendingCommit = null;
		r.epoch = pc.epoch + 1;
		syncAfterAdd(r, pc);
	});
	return { state: 'landed', seq: sent.seq };
}

async function dropPending(chat: Chat, id: string, pc: PendingCommit): Promise<void> {
	await chat.withClient((c) => c.clear_pending_commit(pc.groupId));
	await chat.update(id, (r) => (r.pendingCommit = null));
}

// A commit left pending by an UNKNOWN answer is sent again, one try, or cleared when it lost.
export async function resumeCommit(chat: Chat, id: string): Promise<CommitResult | null> {
	const rec = await chat.rec(id);
	if (!rec.pendingCommit) return null;
	const res = await postCommit(chat, id, rec.pendingCommit);
	return res === 'retry' ? { state: 'unknown' } : res;
}
