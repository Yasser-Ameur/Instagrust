// The encrypted backup (DESIGN 4.10.9, DECISIONS Revision 65, B1 to B5): off until the user turns
// it on with both warnings acknowledged; kept by one device, which holds the role; uploaded at most
// daily while the app is open, with the pins inside; restored with the recovery key, which loads
// the pins before any directory is read.
//
// The device that keeps the backup keeps a key derived from the recovery key for backups only
// (`archive_backup_key`), sealed in the chat store like every record, because every upload derives
// its key from it. The recovery key itself is never kept: what a script on this origin can read
// seals and opens backups and cannot open the identity escrow. It is never put anywhere else.
// The one exception is the rotation: the new recovery key is held in memory only (never written),
// from the moment the kit is shown until the backup key was made from it, and wiped at once when
// this browser keeps no backup, at stop, at sign out and by a timer at ten minutes
// (backup_rotation.svelte.ts). A script on this origin could read it in that time.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { Meta as ServerMeta } from '#lib/api/types.ts';
import { duration } from '#lib/legal/tokens.ts';
import { fromBase64, toBase64 } from './mls.ts';
import type { Chat } from './conversations.ts';
import { DeviceError, listDevices, matches, readEscrow, deviceFailure } from './device.ts';
import {
	LINK_SENTENCES,
	LinkError,
	archiveModule,
	checkArchive,
	checkedPins,
	downloadBlob,
	exportLines,
	importLines,
	mergePins,
	uploadArchive,
	type ArchiveModule
} from './history.ts';
import { claimKitReader, forgetRotationKit, listenForRotation } from './backup_rotation.svelte.ts';

const readKit = claimKitReader();
import {
	NOTICE_SENTENCES,
	backupNotice,
	clearBackupNotice,
	clearBackupNoticeKinds,
	noteBackupStored,
	noteBackupChange,
	setBackupNotice
} from './backup_notice.svelte.ts';
import { readPins, updatePins } from './pins.ts';
import { readRecord, updateRecord } from './warnings.ts';

export const BACKUP = 'backup';
const DAY_MS = 86_400_000;
const HOUR_MS = 3_600_000;
const RETRY_MS = 30_000;
const FORCE_MS = 6 * HOUR_MS;
// What a request made while the lock is held may take (DESIGN 4.10.9): an api call 30 seconds, a
// blob 120 seconds and the stored size plus a margin. A stop waits for a tick at most STOP_MS.
const API_MS = 30_000;
const BLOB_MS = 120_000;
const BLOB_MARGIN = 1_024;
const STOP_MS = 3_000;

// Runs a request that must end: after `ms` the caller gets a failure that is tried again, and the
// request is aborted where it can be.
function bounded<T>(ms: number, work: (signal: AbortSignal) => Promise<T>): Promise<T> {
	const controller = new AbortController();
	return new Promise<T>((resolve, reject) => {
		const timer = setTimeout(() => {
			controller.abort();
			reject(new DeviceError('unreachable'));
		}, ms);
		work(controller.signal).then(
			(value) => {
				clearTimeout(timer);
				resolve(value);
			},
			(e) => {
				clearTimeout(timer);
				reject(e);
			}
		);
	});
}

const callApi = <T>(method: 'GET' | 'PUT' | 'DELETE', path: string, body?: unknown): Promise<T> =>
	bounded(API_MS, (signal) => api<T>(method, path, body, { signal }));
const escrowOf = (userId: string) => bounded(API_MS, () => readEscrow(userId));
const devicesOf = () => bounded(API_MS, () => listDevices());

// The blob the server serves, read as a stream and cut when it is larger than the size the server
// itself gave, plus a margin: the address is the server's to choose.
async function downloadCapped(url: string, size: number): Promise<Uint8Array> {
	const cap = Math.max(0, size) + BLOB_MARGIN;
	return bounded(BLOB_MS, async (signal) => {
		const response = await fetch(url, { cache: 'no-store', credentials: 'same-origin', signal });
		if (!response.ok) throw new LinkError('unreachable');
		const reader = response.body?.getReader();
		if (!reader) {
			const whole = new Uint8Array(await response.arrayBuffer());
			if (whole.length > cap) throw new LinkError('unreachable');
			return whole;
		}
		const chunks: Uint8Array[] = [];
		let total = 0;
		for (;;) {
			const { done, value } = await reader.read();
			if (done) break;
			total += value.length;
			if (total > cap) {
				await reader.cancel().catch(() => {});
				throw new LinkError('unreachable');
			}
			chunks.push(value);
		}
		const out = new Uint8Array(total);
		let at = 0;
		for (const chunk of chunks) {
			out.set(chunk, at);
			at += chunk.length;
		}
		return out;
	});
}

// ------------------------------------------------------------------------------- one at a time

// Every upload, enable, resume, takeover and turning off runs one after the other: first in this
// tab, on a promise chain per chat, and then across the tabs of this browser, under a Web Lock named
// for the user. Where the browser has no Web Locks the chain alone orders the work of one tab, and
// the final write of an upload (below) is what keeps two tabs from overwriting each other's record.
const chains = new WeakMap<Chat, Promise<void>>();

function locked<T>(chat: Chat, work: () => Promise<T>): Promise<T> {
	const acrossTabs = (): Promise<T> => {
		const locks = typeof navigator === 'object' ? navigator.locks : undefined;
		return locks ? (locks.request(`sn-backup:${chat.userId}`, work) as Promise<T>) : work();
	};
	const run = (chains.get(chat) ?? Promise.resolve()).then(acrossTabs);
	chains.set(
		chat,
		run.then(
			() => undefined,
			() => undefined
		)
	);
	return run;
}

export const BACKUP_WARNINGS = {
	history:
		'If you lose every device and your recovery key, your chat history is gone for good. A backup can only be opened with your recovery key.',
	// How long the server keeps an attachment is the operator's setting, so the sentence takes it from
	// GET /meta and, without it, names no span of time.
	attachments: (meta: ServerMeta | null | undefined): string => {
		const days = meta?.retention?.chat_message_days;
		return `${
			days === undefined ? 'Older attachments may' : `Attachments older than ${duration(days)} are`
		} no longer on the server, so a restore shows them as expired. They are not restored.`;
	}
};

export type Acknowledged = { history: boolean; attachments: boolean };

export type BackupErrorKind =
	| 'warnings'
	| 'bad_key'
	| 'wrong_key'
	| 'role_taken'
	| 'needs_confirm'
	| 'none'
	| 'pins_disagree'
	| 'unreadable'
	| 'not_holder'
	| 'stale_key'
	| 'older_backup'
	| 'upload'
	| 'quota'
	| 'unreachable'
	| 'refused'
	| 'busy'
	| 'not_certified'
	| 'unregistered';

export type Holder = { deviceId: string; name: string | null; addedAt: string | null };

const SENTENCES: Record<BackupErrorKind, string> = {
	warnings: 'Tick both boxes to say you have read the warnings, then turn backups on.',
	bad_key: 'That does not look like a recovery key. Check it against your recovery kit.',
	wrong_key: 'That recovery key does not open your chat key. Check it against your recovery kit.',
	role_taken:
		'Another device keeps your backup. Only one device can. You can move it to this device.',
	needs_confirm:
		'This device already holds chats. A restore adds what the backup has and keeps what is here. Confirm to go on.',
	none: 'There is no backup on the server to restore.',
	pins_disagree:
		'Your backup remembers a different chat key for some of your contacts than the server shows now, so nothing was restored. Check their security codes before you trust them.',
	unreadable: 'The backup could not be opened with this recovery key, so nothing was restored.',
	not_holder: 'This device does not keep the backup.',
	stale_key:
		'Your backup is paused because you changed your recovery key. Enter your new recovery key to start backing up again.',
	older_backup:
		'This backup was sealed under an earlier recovery key, so your current recovery key cannot open it. Nothing was restored.',
	upload: LINK_SENTENCES.upload,
	quota: LINK_SENTENCES.quota,
	unreachable: LINK_SENTENCES.unreachable,
	refused: 'The server did not accept the backup. Reload the page and try again.',
	busy: 'Your backup kept changing while it was being made, so it was not recorded. Try again in a moment.',
	not_certified:
		'This device cannot keep the backup yet, because the server does not show it as certified. Your backup on the other device was not touched. Open your devices settings, then try again.',
	unregistered:
		'Your old backup was removed from the server and the new one is not registered yet. This device keeps trying. Your chats are safe on your devices.'
};

export class BackupError extends Error {
	kind: BackupErrorKind;
	holder: Holder | null;
	users: string[];
	constructor(
		kind: BackupErrorKind,
		extra: { holder?: Holder | null; users?: string[]; sentence?: string } = {}
	) {
		super(extra.sentence ?? SENTENCES[kind]);
		this.name = 'BackupError';
		this.kind = kind;
		this.holder = extra.holder ?? null;
		this.users = extra.users ?? [];
	}
}

const DATE = new Intl.DateTimeFormat('en-GB', {
	day: 'numeric',
	month: 'long',
	year: 'numeric',
	timeZone: 'UTC'
});

// The words that tell two devices of one name apart: the day each was added.
export function addedOn(addedAt: string | null): string {
	const at = addedAt ? new Date(addedAt) : null;
	return at && !Number.isNaN(at.getTime()) ? `added on ${DATE.format(at)}` : '';
}

function roleTaken(holder: Holder | null): BackupError {
	const added = addedOn(holder?.addedAt ?? null);
	const who = holder?.name
		? `The device "${holder.name}"${added ? `, ${added},` : ''} keeps`
		: 'Another device keeps';
	return new BackupError('role_taken', {
		holder,
		sentence: `${who} your backup. Only one device can. You can move it to this device.`
	});
}

// What a failure of the archive code means for a backup.
function backupFailure(e: unknown): unknown {
	if (!(e instanceof LinkError)) return e;
	if (e.kind === 'upload' || e.kind === 'quota' || e.kind === 'unreachable')
		return new BackupError(e.kind);
	if (e.kind === 'bad_archive') return new BackupError('unreadable');
	return new BackupError('refused');
}

// -------------------------------------------------------------------------- local record

// `seq`: the identity sequence of the recovery key the backup key came from. `counter`: the number
// sealed inside the last backup this device made, which only goes up. `lastSalt`: the salt of that
// backup, so a different copy on the server is noticed. `lastUploadAt` is the last backup made under
// `seq`, which is the last one the recovery kit of that sequence opens.
type Kept = {
	backupKey: string;
	seq: number | null;
	enabledAt: number;
	lastUploadAt: number | null;
	counter: number;
	// The version of the record on the server as this device last read or was told it (the server
	// counts it, a PUT names it: Revision 77). 0 when there is no record.
	version: number;
	lastSalt: string | null;
	// SHA-256 (hex) of the last ciphertext this device sealed and stored, so the copy the server
	// serves can be compared with it. Null for a record made before the hash was kept.
	sealedHash: string | null;
	// Failed uploads in a row, kept so a reload between tries does not start the count again.
	failures: number;
	// A backup sealed and stored as a blob whose registration (the PUT) the server has not accepted.
	// It is written before the old copy is removed, so a reload in between loses nothing.
	pending: Sent | null;
	// A random id (16 bytes, hex) made at each enable and takeover and sealed inside every copy, so a
	// copy made under the same recovery kit before this enable is not taken for ours. Null for a
	// record made before it existed: the next upload starts one.
	epoch: string | null;
};

// A record without a backup key is one of the first build, which kept the recovery key: it is not
// used, and the person turns backups on again.
async function kept(chat: Chat): Promise<Kept | null> {
	const record = await readRecord<Kept | null>(chat.store, BACKUP, () => null);
	if (!record || typeof record.backupKey !== 'string') return null;
	return {
		...record,
		seq: typeof record.seq === 'number' ? record.seq : null,
		counter: typeof record.counter === 'number' ? record.counter : 0,
		version: typeof record.version === 'number' ? record.version : 0,
		lastSalt: typeof record.lastSalt === 'string' ? record.lastSalt : null,
		sealedHash: typeof record.sealedHash === 'string' ? record.sealedHash : null,
		failures: typeof record.failures === 'number' ? record.failures : 0,
		pending: isSent(record.pending) ? record.pending : null,
		epoch: typeof record.epoch === 'string' ? record.epoch : null
	};
}

function isSent(value: unknown): value is Sent {
	const v = value as Record<string, unknown> | null;
	return (
		typeof v === 'object' &&
		v !== null &&
		typeof v.blob === 'string' &&
		typeof v.salt === 'string' &&
		typeof v.sealedHash === 'string' &&
		typeof v.backupKey === 'string' &&
		typeof v.seq === 'number' &&
		typeof v.epoch === 'string' &&
		typeof v.counter === 'number'
	);
}

async function keep(chat: Chat, value: Kept): Promise<void> {
	await chat.store.put(BACKUP, new TextEncoder().encode(JSON.stringify(value)));
}

async function forget(chat: Chat): Promise<void> {
	await chat.store.remove(BACKUP);
}

// ------------------------------------------------------------------------------- state

export type BackupState =
	| { kind: 'off' }
	| {
			kind: 'mine';
			updatedAt: string;
			byteSize: number;
			// When the last backup the current recovery kit opens was made, or null when there is none,
			// it is not known, or the copy on the server is not verified to be it (replaced, unverified).
			openableAt: number | null;
			// This device keeps a backup key from an earlier recovery key and has stopped uploading.
			stale: boolean;
			// The record is one of the first build, which did not note which recovery key its key came
			// from: whether the current kit opens the copy cannot be told without that key.
			legacy: boolean;
			// The escrow could not be read, so whether the kit changed is not known.
			unknown: boolean;
			// The server has no copy, though this device made one within the day.
			missing: boolean;
			// The copy on the server is not the last one this device made.
			replaced: boolean;
			// The copy on the server was sealed under this device's earlier backup key, and no backup under
			// the current one has been made yet.
			olderCopy: boolean;
			// The old copy was removed and the new one is sealed and stored but not registered yet.
			unregistered: boolean;
			// The copy could not be downloaded to be compared: it is not known to be the last one.
			unverified: boolean;
	  }
	| {
			kind: 'other';
			holder: Holder;
			// The only copy on the server was made before the current recovery kit.
			predatesKit: boolean;
			// The escrow could not be read, so whether the copy predates the kit is not known.
			unknown: boolean;
	  };

type Stored = {
	device_id: string;
	blob_url: string;
	byte_size: number;
	kdf_salt: string;
	format_version: number;
	version: number;
	updated_at: string;
};

async function readStored(): Promise<Stored | null> {
	try {
		return await callApi<Stored>('GET', '/me/backup');
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 404) return null;
		throw deviceFailure(e);
	}
}

async function holderOf(deviceId: string): Promise<Holder> {
	const row = (await devicesOf().catch(() => [])).find((d) => d.id === deviceId);
	return { deviceId, name: row?.name ?? null, addedAt: row?.created_at ?? null };
}

const isYoung = (record: Kept, at: number): boolean =>
	record.lastUploadAt !== null && at - record.lastUploadAt < DAY_MS;

// Drops the kept record when the server, asked again, still says what made it useless. Inside the
// lock it is done at once; outside, it waits its turn, so it never drops the record of an enable
// that is under way.
function forgetWhen(
	chat: Chat,
	inLock: boolean,
	useless: (stored: Stored | null) => boolean
): Promise<boolean> {
	const drop = async (): Promise<boolean> => {
		const stored = await readStored().catch(() => undefined);
		if (stored === undefined || !useless(stored)) return false;
		await forget(chat);
		return true;
	};
	return inLock ? drop() : locked(chat, drop);
}

// Whether backups are off, kept by this device, or kept by another. A copy of the key this device
// holds for a role it no longer has is dropped. What it could not check is said as unknown, never as
// current.
export function readBackupState(chat: Chat): Promise<BackupState> {
	return stateOf(chat, false);
}

async function stateOf(chat: Chat, inLock: boolean): Promise<BackupState> {
	const stored = await readStored();
	if (!stored) {
		const record = await kept(chat);
		if (!record) return { kind: 'off' };
		// Nothing on the server and a sealed upload waiting: the registration is still to come.
		if (record.pending) {
			setBackupNotice(chat.userId, 'unregistered', true);
			return { kind: 'mine', ...MINE, updatedAt: '', byteSize: 0, unregistered: true };
		}
		// A copy that is gone one day after this device made it is told, not forgotten with the key.
		if (isYoung(record, Date.now())) {
			setBackupNotice(chat.userId, 'missing', true);
			return { kind: 'mine', ...MINE, updatedAt: '', byteSize: 0, missing: true };
		}
		await forgetWhen(chat, inLock, (s) => s === null);
		return { kind: 'off' };
	}
	if (stored.device_id === chat.deviceId) {
		const base = {
			kind: 'mine',
			...MINE,
			updatedAt: stored.updated_at,
			byteSize: stored.byte_size
		} as const;
		const record = await kept(chat);
		if (!record) return base;
		const held = await escrowOf(chat.userId).catch(() => null);
		// The escrow could not be read: whether the kit changed is not known, so no date is shown as
		// openable and a pause already raised stays.
		if (held === null) return { ...base, unknown: true };
		const stale = record.seq !== held.seq;
		const legacy = stale && record.seq === null;
		if (stale) setBackupNotice(chat.userId, legacy ? 'legacy_key' : 'stale_key', true);
		else clearBackupNoticeKinds(chat.userId, ['stale_key', 'legacy_key', 'missing'], true);
		if (stale) return { ...base, stale, legacy };
		const verdict = await verifyCopy(chat, record, stored);
		return {
			...base,
			openableAt: verdict === 'ours' ? record.lastUploadAt : null,
			replaced: verdict === 'not_ours',
			olderCopy: verdict === 'older',
			unverified: verdict === 'unverified'
		};
	}
	if (await kept(chat)) {
		const dropped = await forgetWhen(
			chat,
			inLock,
			(s) => s !== null && s.device_id !== chat.deviceId
		);
		if (dropped) setBackupNotice(chat.userId, 'role_lost');
	}
	const held = await escrowOf(chat.userId).catch(() => null);
	// A salt with no marker was made before the kit noted its sequence, which began at 1: once the
	// identity is past it, that copy cannot be the current kit's.
	const made = saltSeq(stored.kdf_salt) ?? 1;
	return {
		kind: 'other',
		holder: await holderOf(stored.device_id),
		predatesKit: held !== null && made < held.seq,
		unknown: held === null
	};
}

const MINE = {
	openableAt: null,
	stale: false,
	legacy: false,
	unknown: false,
	missing: false,
	replaced: false,
	olderCopy: false,
	unregistered: false,
	unverified: false
} as const;

// ------------------------------------------------------------------- the seal and the copy

// The salt of a backup tells which identity sequence its key came from: eight random bytes, a
// marker, and the sequence. The server learns nothing it does not hold (it serves the sequence),
// and a restore can say "made before you last changed your recovery key" without opening it.
const SALT_MARK = [0x73, 0x62, 0x6b, 0x31];

function saltFor(mod: ArchiveModule, seq: number): Uint8Array {
	const salt = mod.archive_new_backup_salt();
	salt.set(SALT_MARK, 8);
	new DataView(salt.buffer, salt.byteOffset + 12, 4).setUint32(0, Math.min(seq, 0xffffffff));
	return salt;
}

function saltSeq(salt: string): number | null {
	try {
		return seqOfSalt(fromBase64(salt));
	} catch {
		return null;
	}
}

function seqOfSalt(salt: Uint8Array): number | null {
	if (salt.length !== 16 || !SALT_MARK.every((b, i) => salt[8 + i] === b)) return null;
	return new DataView(salt.buffer, salt.byteOffset + 12, 4).getUint32(0);
}

// The first line of a backup after the pins: the counter the holder only raises.
const META = 'sn_backup';
const metaLine = (counter: number, epoch: string): string =>
	JSON.stringify({ [META]: { counter, epoch } });

const newEpoch = (): string => hex(crypto.getRandomValues(new Uint8Array(16)));

type Meta = { counter?: unknown; epoch?: unknown };

function metaOf(line: string): Meta | undefined {
	try {
		return (JSON.parse(line) as Record<string, Meta | undefined>)[META];
	} catch {
		return undefined;
	}
}

function counterOf(line: string): number | null {
	const meta = metaOf(line);
	return typeof meta?.counter === 'number' ? meta.counter : null;
}

const isMeta = (line: string): boolean => counterOf(line) !== null;

const hex = (bytes: Uint8Array): string =>
	[...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');

async function sha256(bytes: Uint8Array): Promise<string> {
	return hex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes as BufferSource)));
}

// What the copy on the server is, set against what this device sealed last. It is downloaded, which
// for a backup of several megabytes is a cost: one download per check, and the upkeep makes one
// check per tick.
//   ours: the stored bytes are the last ciphertext this device sealed (the hash kept in the record
//     matches), or another copy of its own that opens under its key with a counter not lower.
//   older: this device made no backup under its current key yet.
//   not_ours: another blob under the kept salt, a record that has nothing to compare with, a copy
//     that does not open, or one with a lower or missing counter (an old copy put back).
//   unverified: the blob could not be downloaded. That is not a finding either way.
type Verdict = 'ours' | 'not_ours' | 'older' | 'unverified';

async function verifyCopy(chat: Chat, record: Kept, stored: Stored): Promise<Verdict> {
	// No backup under this key was made yet (a rekey whose upload did not finish): the copy is the
	// one of the earlier key, not a replacement.
	// A sealed upload waits for its answer and the server holds exactly it: the PUT was applied and
	// the answer was lost. That copy is the one this device made, under the current key.
	if (record.pending && stored.kdf_salt === record.pending.salt) return 'ours';
	if (!record.lastSalt) return 'older';
	const sameSalt = stored.kdf_salt === record.lastSalt;
	if (sameSalt && !record.sealedHash) return 'not_ours';
	let bytes: Uint8Array;
	try {
		bytes = await downloadCapped(stored.blob_url, stored.byte_size);
	} catch {
		return 'unverified';
	}
	if (sameSalt) return (await sha256(bytes)) === record.sealedHash ? 'ours' : 'not_ours';
	const key = fromBase64(record.backupKey);
	try {
		const mod = await archiveModule(chat);
		const opened = JSON.parse(mod.archive_open_backup(key, fromBase64(stored.kdf_salt), bytes)) as {
			messages?: string[];
		};
		const line = (opened.messages ?? []).find((l) => counterOf(l) !== null);
		const meta = line === undefined ? undefined : metaOf(line);
		// Ours is the same epoch with a counter not lower. A record that has no epoch cannot tell its
		// own copies from an older enable's: the next upload makes one.
		return record.epoch !== null &&
			meta?.epoch === record.epoch &&
			typeof meta.counter === 'number' &&
			meta.counter >= record.counter
			? 'ours'
			: 'not_ours';
	} catch {
		return 'not_ours';
	} finally {
		key.fill(0);
	}
}

// ------------------------------------------------------------------------------ the key

// The recovery key as bytes, after checking it opens this account's escrow to the seed of the key
// the server serves. A mistyped key never starts a backup it could not restore.
async function checkedKey(
	chat: Chat,
	typed: string,
	mod: ArchiveModule
): Promise<{ key: Uint8Array; seq: number }> {
	let key: Uint8Array;
	try {
		key = mod.recovery_key_parse(typed);
	} catch {
		throw new BackupError('bad_key');
	}
	let seed: Uint8Array | null = null;
	try {
		const held = await escrowOf(chat.userId);
		try {
			seed = mod.open_identity_escrow(fromBase64(held.escrow), key, fromBase64(held.salt));
		} catch {
			throw new BackupError('wrong_key');
		}
		if (!matches(mod, seed, chat.userId, held.key)) throw new BackupError('wrong_key');
		return { key, seq: held.seq };
	} catch (e) {
		key.fill(0);
		throw e;
	} finally {
		seed?.fill(0);
	}
}

// ---------------------------------------------------------------------- enable, upload

function needBoth(ack: Acknowledged): void {
	if (!ack.history || !ack.attachments) throw new BackupError('warnings');
}

// Turns backups on for this device: both warnings acknowledged first, then the key checked, then
// the role looked at, then the first upload. Nothing leaves before the warnings are acknowledged.
export async function enableBackup(
	chat: Chat,
	options: { recoveryKey: string; acknowledged: Acknowledged }
): Promise<{ replacedEarlier: boolean }> {
	needBoth(options.acknowledged);
	return locked(chat, async () => {
		const mod = await archiveModule(chat);
		const { key, seq } = await checkedKey(chat, options.recoveryKey, mod);
		try {
			const state = await stateOf(chat, true);
			if (state.kind === 'other') throw roleTaken(state.holder);
			const replacedEarlier = await earlierCopy(seq);
			await begin(chat, mod, key, seq, false);
			return { replacedEarlier };
		} finally {
			key.fill(0);
		}
	});
}

// Keeps the backup key this device needs for every upload, derived from the recovery key, and
// makes the first upload.
async function begin(
	chat: Chat,
	mod: ArchiveModule,
	recoveryKey: Uint8Array,
	seq: number,
	release: boolean,
	password: string | null = null
): Promise<void> {
	const backupKey = mod.archive_backup_key(recoveryKey);
	try {
		await keep(chat, {
			backupKey: toBase64(backupKey),
			seq,
			enabledAt: Date.now(),
			lastUploadAt: null,
			counter: 0,
			version: 0,
			lastSalt: null,
			sealedHash: null,
			failures: 0,
			pending: null,
			epoch: newEpoch()
		});
	} finally {
		backupKey.fill(0);
	}
	try {
		if (release) await replaceCopy(chat, password);
		else await uploadNow(chat);
	} catch (e) {
		if (await nothingRegistered(chat)) await forget(chat);
		else if (!(e instanceof BackupError && (e.kind === 'stale_key' || e.kind === 'role_taken')))
			setBackupNotice(chat.userId, (await kept(chat))?.pending ? 'unregistered' : 'failing');
		throw e;
	}
}

// Whether the server has registered nothing of this device's attempt: no sealed upload waits for
// its PUT, and the server's own answer says this device does not hold the copy. An answer that
// cannot be had is not "nothing": the record stays.
async function nothingRegistered(chat: Chat): Promise<boolean> {
	if ((await kept(chat))?.pending) return false;
	const stored = await readStored().catch(() => undefined);
	return stored === null || (stored !== undefined && stored.device_id !== chat.deviceId);
}

// This device's own row must be active, certified and not expired, or the PUT after the DELETE is
// refused (the server answers 404 to such a device). The list is the endpoint the client already
// reads; the identity sequence of the certificate is not in it, and a rotation certifies every
// active device in the same step.
async function requireCertified(chat: Chat): Promise<void> {
	const row = (await devicesOf()).find((d) => d.id === chat.deviceId);
	if (!row || row.state !== 'active' || !row.certificate || (row.expires_at_ms ?? 0) < Date.now())
		throw new BackupError('not_certified');
}

// Whether the copy on the server was sealed under a recovery key earlier than `seq`, which no
// current kit opens: the first backup after a reset replaces such a copy, and the person is told it
// could not be kept. The salt says it (bytes 8 to 12 the marker, 12 to 16 the sequence); a salt of
// the first build has no marker and belongs to the first key.
async function earlierCopy(seq: number): Promise<boolean> {
	const stored = await readStored().catch(() => null);
	if (!stored) return false;
	const salt = fromBase64(stored.kdf_salt);
	if (salt.length !== 16) return false;
	const marked = String.fromCharCode(...salt.slice(8, 12)) === 'sbk1';
	const sealed = marked ? new DataView(salt.buffer, salt.byteOffset + 12, 4).getUint32(0) : 1;
	return sealed < seq;
}

// Takes the role from the device that holds it without ever leaving the account with no copy for
// longer than it takes the server to answer one PUT: the new backup is sealed and its blob stored
// first, the role is freed after, and the registration is tried again if its answer is lost. A
// failure before the DELETE leaves the old copy where it was.
async function replaceCopy(chat: Chat, password: string | null): Promise<void> {
	const sent = await seal(chat);
	// The sealed upload is kept before the old copy goes, so a reload or a failed PUT loses nothing.
	await setPending(chat, sent);
	try {
		await callApi<void>('DELETE', '/me/backup', { password });
	} catch (e) {
		await setPending(chat, null);
		throw deviceFailure(e);
	}
	// The DELETE took the record and its version with it.
	await setVersion(chat, 0);
	if (await registerAgain(chat, sent)) return;
	// The registration went through but a rotation overtook it: make the backup again.
	await uploadNow(chat);
}

const PUT_WAITS = [0, 400, 1_200];

// Registers the sealed upload, the same PUT each time (the server takes it twice). After the DELETE
// a failure keeps the record and the upload, tells the user the truth, and leaves the retry to the
// upkeep.
async function registerAgain(chat: Chat, sent: Sent): Promise<boolean> {
	for (const wait of PUT_WAITS) {
		if (wait > 0) await chat.sleep(wait);
		try {
			return await register(chat, sent);
		} catch (e) {
			if (e instanceof BackupError && e.kind === 'role_taken') throw e;
		}
	}
	setBackupNotice(chat.userId, 'unregistered');
	noteBackupChange();
	// A page that stays open does not wait for its hourly tick: the upkeep arms the retry now.
	pendingListeners.get(chat.userId)?.();
	throw new BackupError('unregistered');
}

// The upkeep of a user's open chat, told when a sealed upload waits for its PUT, so it retries
// after 30 seconds and then with a doubling wait (a lost answer must not stop the retries).
const pendingListeners = new Map<string, () => void>();

async function setVersion(chat: Chat, version: number): Promise<void> {
	await updateRecord<Kept | null>(
		chat.store,
		BACKUP,
		() => null,
		(r) => (r ? { ...r, version } : r)
	);
}

async function setPending(chat: Chat, pending: Sent | null): Promise<void> {
	await updateRecord<Kept | null>(
		chat.store,
		BACKUP,
		() => null,
		(r) => (r ? { ...r, pending } : r)
	);
}

// Moves the role to this device: the same checks, then the new backup is sealed and uploaded, and
// only then the role is freed (DELETE) and taken (PUT), which the user asked for. The server needs
// the DELETE, because it answers 409 to a PUT from a device that does not hold the role, and a
// revoked holder keeps it.
export async function takeOverBackup(
	chat: Chat,
	options: { recoveryKey: string; acknowledged: Acknowledged; password?: string | null }
): Promise<{ replacedEarlier: boolean }> {
	needBoth(options.acknowledged);
	return locked(chat, async () => {
		const mod = await archiveModule(chat);
		const { key, seq } = await checkedKey(chat, options.recoveryKey, mod);
		try {
			const state = await stateOf(chat, true);
			// The role is freed only for a device the server will let take it.
			if (state.kind === 'other') await requireCertified(chat);
			const replacedEarlier = await earlierCopy(seq);
			await begin(chat, mod, key, seq, state.kind === 'other', options.password ?? null);
			return { replacedEarlier };
		} finally {
			key.fill(0);
		}
	});
}

// The backup key of the new recovery key, kept in place of the old one. The counter goes on.
async function rekey(
	chat: Chat,
	mod: ArchiveModule,
	recoveryKey: Uint8Array,
	seq: number
): Promise<Kept> {
	const backupKey = mod.archive_backup_key(recoveryKey);
	try {
		await updateRecord<Kept | null>(
			chat.store,
			BACKUP,
			() => null,
			(r) =>
				r
					? {
							...r,
							backupKey: toBase64(backupKey),
							seq,
							lastUploadAt: null,
							lastSalt: null,
							sealedHash: null
						}
					: r
		);
	} finally {
		backupKey.fill(0);
	}
	// The backup key is made: the recovery key that was held for it is not needed any longer.
	forgetRotationKit(chat.userId);
	const record = await kept(chat);
	if (!record) throw new BackupError('not_holder');
	return record;
}

// The recovery key changed since this device made its key. Nothing is sealed under the old key. A
// rotation seen a moment ago on this page hands over the new recovery key, which is checked
// against the escrow before it is used; without it the backup stops and says so.
async function afterKeyChange(
	chat: Chat,
	mod: ArchiveModule,
	current: number,
	record: Kept
): Promise<Kept> {
	const text = readKit?.(chat.userId) ?? null;
	if (text !== null) {
		try {
			const { key, seq } = await checkedKey(chat, text, mod);
			try {
				if (seq === current) return await rekey(chat, mod, key, seq);
			} finally {
				key.fill(0);
			}
		} catch (e) {
			if (!(e instanceof BackupError)) throw e;
		}
		// The held key is not the current one: it opens nothing and is not kept.
		forgetRotationKit(chat.userId);
	}
	// A record of the first build has no sequence: it is not known to be out of date, and the
	// words say what is true.
	if (record.seq === null) {
		setBackupNotice(chat.userId, 'legacy_key');
		throw new BackupError('stale_key', { sentence: NOTICE_SENTENCES.legacy_key });
	}
	setBackupNotice(chat.userId, 'stale_key');
	throw new BackupError('stale_key');
}

// One backup: the history and the pins, sealed under the backup key with a fresh salt, uploaded,
// and registered with the server. Before anything is sealed the key is compared with the identity
// the server holds now. A 409 means another device holds the role now.
export function uploadBackup(chat: Chat): Promise<void> {
	return locked(chat, () => uploadNow(chat)).catch((e: unknown) => {
		// An answer that was lost after the server applied the PUT leaves a copy this device cannot
		// vouch for: a page that stays open looks again after 30 seconds and then with a doubling
		// wait, as it does for a takeover, not at the next hourly tick. A lost role or a changed
		// recovery key is not retried: the notice says what to do.
		if (!(e instanceof BackupError && (e.kind === 'stale_key' || e.kind === 'role_taken')))
			pendingListeners.get(chat.userId)?.();
		throw e;
	});
}

// A backup that was sealed under a key or an identity that changed while it was on its way is not
// recorded as the last one: the work is done again, a few times at most.
async function uploadNow(chat: Chat): Promise<void> {
	for (let attempt = 0; attempt < 3; attempt++) if (await sealAndPut(chat)) return;
	throw new BackupError('busy');
}

// Answers false when the backup was sent but is not the last one this device may claim.
async function sealAndPut(chat: Chat): Promise<boolean> {
	return register(chat, await seal(chat));
}

// A backup sealed and stored as a blob, not yet registered with the server.
type Sent = {
	backupKey: string;
	seq: number;
	counter: number;
	epoch: string;
	salt: string;
	sealedHash: string;
	blob: string;
};

async function seal(chat: Chat): Promise<Sent> {
	let record = await kept(chat);
	if (!record) throw new BackupError('not_holder');
	const mod = await archiveModule(chat);
	const held = await escrowOf(chat.userId);
	if (record.seq !== held.seq) record = await afterKeyChange(chat, mod, held.seq, record);
	const key = fromBase64(record.backupKey);
	try {
		const pins = await readPins(chat.store);
		const counter = record.counter + 1;
		const epoch = record.epoch ?? newEpoch();
		const lines = [metaLine(counter, epoch), ...(await exportLines(chat))];
		const salt = saltFor(mod, held.seq);
		let sealed: Uint8Array;
		try {
			sealed = mod.archive_seal_backup(key, salt, JSON.stringify(pins), JSON.stringify(lines));
		} catch {
			throw new DeviceError('module');
		}
		const sealedHash = await sha256(sealed);
		let blob: string;
		try {
			blob = await bounded(BLOB_MS, () => uploadArchive(sealed, 'backup'));
		} catch (e) {
			throw backupFailure(e);
		}
		return {
			backupKey: record.backupKey,
			seq: held.seq,
			counter,
			epoch,
			salt: toBase64(salt),
			sealedHash,
			blob
		};
	} finally {
		key.fill(0);
	}
}

// Registers a stored backup, then checks that it is still the last one this device may claim.
async function register(chat: Chat, sent: Sent): Promise<boolean> {
	let version: number;
	try {
		const answer = await callApi<{ version: number }>('PUT', '/me/backup', {
			device_id: chat.deviceId,
			blob: sent.blob,
			kdf_salt: sent.salt,
			format_version: 1,
			expected_version: (await kept(chat))?.version ?? 0
		});
		version = typeof answer?.version === 'number' ? answer.version : 0;
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 409 && e.extra?.reason === 'old_identity') {
			// The server holds a newer identity than the key this backup was sealed under: the same
			// pause as a recovery key changed on another device (Revision 77).
			setBackupNotice(chat.userId, 'stale_key');
			throw new BackupError('stale_key');
		}
		if (e instanceof ApiFailure && e.status === 409 && e.extra?.reason === 'version') {
			// The record changed since this device read it: another tab of its own, or a thief of its
			// session. This device is the holder, so it takes the version the server names and seals
			// again, which replaces whatever copy is there; no value anyone sent can keep it from that.
			await setVersion(chat, typeof e.extra.version === 'number' ? e.extra.version : 0);
			return false;
		}
		if (e instanceof ApiFailure && e.status === 409) {
			await forget(chat);
			setBackupNotice(chat.userId, 'role_lost');
			const stored = await readStored().catch(() => null);
			throw roleTaken(stored ? await holderOf(stored.device_id) : null);
		}
		if (e instanceof ApiFailure && e.status === 404) throw new BackupError('refused');
		throw deviceFailure(e);
	}
	// The server accepted a registration: whatever upload a takeover left waiting is stale now, as
	// the server holds a copy of this device and the next backup names its version.
	await updateRecord<Kept | null>(
		chat.store,
		BACKUP,
		() => null,
		(r) => (r ? { ...r, version, pending: null } : r)
	);
	// The escrow is read again now that the copy is stored. A rotation that landed while the
	// backup was on its way makes this copy one the current kit cannot open: it is not recorded,
	// and the caller seals again under the new key or raises the pause. What is left is the time
	// between the server taking the PUT and this read (DESIGN 4.10.9).
	if ((await escrowOf(chat.userId)).seq !== sent.seq) return false;
	// The record is written only if it still holds the key and the identity sequence this backup
	// was sealed with. Another tab may have changed the key since: then lastSalt and lastUploadAt
	// stay as they are, the notice stays, and the caller makes a new backup at once.
	let written = false;
	await updateRecord<Kept | null>(
		chat.store,
		BACKUP,
		() => null,
		(r) => {
			written = false;
			if (!r || r.seq !== sent.seq || r.backupKey !== sent.backupKey) return r;
			written = true;
			return {
				...r,
				lastUploadAt: Date.now(),
				counter: sent.counter,
				epoch: r.epoch ?? sent.epoch,
				lastSalt: sent.salt,
				sealedHash: sent.sealedHash,
				failures: 0
			};
		}
	);
	if (!written) return false;
	clearBackupNotice(chat.userId);
	noteBackupStored(chat.userId);
	return true;
}

// What failed before a copy was found stored no longer counts.
async function clearFailures(chat: Chat): Promise<void> {
	await updateRecord<Kept | null>(
		chat.store,
		BACKUP,
		() => null,
		(r) => (r ? { ...r, failures: 0 } : r)
	);
}

// A failure is counted in the record, so the tick that ends with a count above zero arms the retry
// after 30 seconds (a dropped pending upload leaves no pending record to say so).
async function countFailure(chat: Chat): Promise<void> {
	await updateRecord<Kept | null>(
		chat.store,
		BACKUP,
		() => null,
		(r) => (r ? { ...r, failures: (r.failures ?? 0) + 1 } : r)
	).catch(() => null);
}

// Registers the sealed upload a takeover left waiting, the same PUT. A failure keeps it and says so.
async function registerPending(chat: Chat, sent: Sent): Promise<void> {
	try {
		if (!(await register(chat, sent))) {
			// A rotation overtook it, or the server named a newer version and released the upload:
			// either way the same blob is never sent again, and the backup is made again.
			await setPending(chat, null);
			await uploadNow(chat);
		}
	} catch (e) {
		if (e instanceof BackupError && (e.kind === 'stale_key' || e.kind === 'role_taken')) return;
		if (e instanceof BackupError && e.kind === 'refused') {
			// The server does not know the upload any more (it was released, or its time ran out), or
			// refuses this device: drop it and seal again from this device's own state in the same
			// tick. If the device is refused too, that attempt fails and says so.
			try {
				await setPending(chat, null);
				await uploadNow(chat);
				return;
			} catch (again) {
				if (
					again instanceof BackupError &&
					(again.kind === 'stale_key' || again.kind === 'role_taken')
				)
					return;
			}
		}
		setBackupNotice(chat.userId, 'unregistered');
		await countFailure(chat);
	}
}

// Starts backups again on the device that keeps them, with the new recovery key, after the
// recovery key changed on another device.
export function resumeBackup(chat: Chat, options: { recoveryKey: string }): Promise<void> {
	return locked(chat, async () => {
		if (!(await kept(chat))) throw new BackupError('not_holder');
		const mod = await archiveModule(chat);
		const { key, seq } = await checkedKey(chat, options.recoveryKey, mod);
		try {
			const stored = await readStored();
			if (stored && stored.device_id !== chat.deviceId)
				throw roleTaken(await holderOf(stored.device_id));
			await rekey(chat, mod, key, seq);
		} finally {
			key.fill(0);
		}
		await uploadNow(chat);
	});
}

// Turns backups off. The holder deletes the server's copy; another device only drops what it kept.
export function disableBackup(
	chat: Chat,
	options: { password?: string | null } = {}
): Promise<void> {
	return locked(chat, async () => {
		const state = await stateOf(chat, true);
		if (state.kind !== 'other') {
			try {
				await callApi<void>('DELETE', '/me/backup', { password: options.password ?? null });
			} catch (e) {
				throw deviceFailure(e);
			}
		}
		await forget(chat);
	});
}

// Uploads when this device keeps the backup and the last upload is over a day old, or the copy on
// the server is not the last one it made: once at start and then every hour while the app is
// open. A failed try is counted, not hidden: a lost role or a changed recovery key is told to the
// user at once (backup_notice), and three failures in a row are told too. The returned function
// ends it and answers when the try under way has ended.
export function startBackupUpkeep(
	chat: Chat,
	options: {
		now?: () => number;
		every?: number;
		retry?: number;
		stopWait?: number;
		onDone?: () => void;
	} = {}
): () => Promise<void> {
	const now = options.now ?? Date.now;
	let stopped = false;
	let unchecked = 0;
	let forcedAt: number | null = null;
	let running: Promise<unknown> = Promise.resolve();
	const once = async (): Promise<void> => {
		try {
			const record = await kept(chat);
			if (!record) {
				// This browser keeps no backup: a held recovery key has no use here.
				forgetRotationKit(chat.userId);
				return;
			}
			if (record.pending) {
				await registerPending(chat, record.pending);
				options.onDone?.();
				return;
			}
			const young = record.lastUploadAt !== null && now() - record.lastUploadAt < DAY_MS;
			if (young) {
				const stored = await readStored();
				// A copy that is gone, or kept by another device, within the day is told, and the
				// record is not forgotten on one answer.
				if (!stored) {
					setBackupNotice(chat.userId, 'missing');
					return;
				}
				if (stored.device_id !== chat.deviceId) {
					const gone = await forgetWhen(
						chat,
						true,
						(s) => s !== null && s.device_id !== chat.deviceId
					);
					if (gone) setBackupNotice(chat.userId, 'role_lost');
					return;
				}
				// A changed recovery key and a copy that is not ours are each reason to go on. A copy
				// that could not be checked is neither: it is tried again at the next tick.
				const held = await escrowOf(chat.userId);
				if (held.seq === record.seq) {
					const verdict = await verifyCopy(chat, record, stored);
					if (verdict === 'unverified') {
						unchecked += 1;
						if (unchecked >= 3) setBackupNotice(chat.userId, 'unverified');
						return;
					}
					if (verdict === 'ours') {
						// What this tab raised earlier, or another tab did, no longer holds. A copy of ours
						// with a version this device never saw is a PUT whose answer was lost: it takes
						// that version, so its next upload names the one the server holds.
						const adopted = stored.version !== record.version;
						if (adopted) {
							await setVersion(chat, stored.version);
							// The copy was stored, though its answer was lost: what said it was not goes.
							await clearFailures(chat);
							noteBackupStored(chat.userId);
						}
						unchecked = 0;
						clearBackupNoticeKinds(chat.userId, [
							'stale_key',
							'legacy_key',
							'missing',
							'unverified',
							'replaced',
							...(adopted ? (['failing', 'unregistered'] as const) : [])
						]);
						return;
					}
					// The server keeps serving a copy this device did not make: one corrective upload per six
					// hours, and the notice says why the next one waits.
					if (verdict === 'not_ours') {
						if (forcedAt !== null && now() - forcedAt < FORCE_MS) {
							setBackupNotice(chat.userId, 'replaced');
							return;
						}
						forcedAt = now();
					}
				}
			}
			unchecked = 0;
			await uploadNow(chat);
			options.onDone?.();
		} catch (e) {
			if (e instanceof BackupError && (e.kind === 'stale_key' || e.kind === 'role_taken')) return;
			// The count is kept in the record. After a rekey no backup the current kit opens exists,
			// so one failure is already told.
			let failed = 0;
			let nothingOpenable = false;
			await updateRecord<Kept | null>(
				chat.store,
				BACKUP,
				() => null,
				(r) => {
					if (!r) return r;
					failed = (r.failures ?? 0) + 1;
					nothingOpenable = r.lastUploadAt === null;
					return { ...r, failures: failed };
				}
			).catch(() => null);
			if (failed >= 3 || nothingOpenable) setBackupNotice(chat.userId, 'failing');
		}
	};
	// A registration still to come is tried again sooner than the hour, with a growing wait.
	let wait = options.retry ?? RETRY_MS;
	let retryTimer: ReturnType<typeof setTimeout> | null = null;
	const armRetry = () => {
		if (stopped || chat.isClosed || retryTimer !== null) return;
		retryTimer = setTimeout(tick, wait);
		wait = Math.min(wait * 2, options.every ?? HOUR_MS);
	};
	const tick = () => {
		running = running.then(async () => {
			if (stopped || chat.isClosed) return;
			await locked(chat, once);
			if (retryTimer !== null) clearTimeout(retryTimer);
			retryTimer = null;
			if (stopped || chat.isClosed) return;
			// A registration still to come, or a try that failed, is asked again soon.
			const left = await kept(chat).catch(() => null);
			if (left?.pending || (left?.failures ?? 0) > 0) armRetry();
			else wait = options.retry ?? RETRY_MS;
		});
		return running;
	};
	pendingListeners.set(chat.userId, armRetry);
	// A rotation made on this page: the backup is sealed again at once under the new key.
	const unlisten = listenForRotation(async (userId) => {
		if (userId === chat.userId) await tick();
	});
	// Whatever ends this upkeep, the held recovery key goes with it: a stop, or the chat closing at
	// sign out.
	chat.onClose(() => forgetRotationKit(chat.userId));
	void tick();
	const timer = setInterval(tick, options.every ?? HOUR_MS);
	// A tab that comes back to the front while a notice stands looks again, so a pause another tab
	// ended does not stay on this one until the next hour.
	const doc = typeof document === 'object' ? document : undefined;
	const onVisible = () => {
		if (doc?.visibilityState === 'visible' && !stopped && backupNotice(chat.userId) !== null)
			void tick();
	};
	doc?.addEventListener('visibilitychange', onVisible);
	return async () => {
		stopped = true;
		doc?.removeEventListener('visibilitychange', onVisible);
		clearInterval(timer);
		if (retryTimer !== null) clearTimeout(retryTimer);
		unlisten();
		if (pendingListeners.get(chat.userId) === armRetry) pendingListeners.delete(chat.userId);
		forgetRotationKit(chat.userId);
		// A tick that hangs is not waited for beyond a few seconds: its own requests end on their timeouts.
		let giveUp: ReturnType<typeof setTimeout> | undefined;
		await Promise.race([
			running,
			new Promise((resolve) => (giveUp = setTimeout(resolve, options.stopWait ?? STOP_MS)))
		]);
		clearTimeout(giveUp);
	};
}

// ------------------------------------------------------------------ from the rotation flow

// The chat of a page that has none, opened here so the rotation flow imports only this module.
async function openOwnChat(userId: string): Promise<Chat> {
	return (await import('./conversations.ts')).Chat.open({ userId });
}

// A rotation made on a page where no upkeep listens: the backup is moved under the new key from the
// rotation flow itself. A browser that keeps no backup has no use for the held key, which is wiped
// at once. Never throws; what failed is told by the notice, and the upkeep tries again later.
export async function backupAfterRotation(
	userId: string,
	open?: (userId: string) => Promise<Chat>
): Promise<void> {
	let chat: Chat;
	try {
		chat = await (open ?? openOwnChat)(userId);
	} catch {
		forgetRotationKit(userId);
		return;
	}
	try {
		await locked(chat, async () => {
			if (!(await kept(chat))) {
				forgetRotationKit(userId);
				return;
			}
			try {
				await uploadNow(chat);
			} catch (e) {
				if (e instanceof BackupError && (e.kind === 'stale_key' || e.kind === 'role_taken')) return;
				setBackupNotice(userId, 'failing');
			}
		});
	} catch {
		// The backup says for itself what it could not do.
	} finally {
		// This path has no upkeep to retry with: a key the rekey did not use is not kept.
		forgetRotationKit(userId);
		await chat.close().catch(() => {});
	}
}

// ----------------------------------------------------------------------------- restore

export type Restored = { imported: number; skipped: number; pins: number };

// Restores the backup. The order is the point: the key is checked, the backup opened, its pins
// loaded into this device's store, and only then is any directory read, so the keys the server
// serves are measured against the pins the backup holds. A pin that disagrees stops the restore
// before any history is written.
export async function restoreBackup(
	chat: Chat,
	options: { recoveryKey: string; overwrite?: boolean }
): Promise<Restored> {
	const mod = await archiveModule(chat);
	if (!options.overwrite && (await holdsState(chat))) throw new BackupError('needs_confirm');
	const { key: checked, seq } = await checkedKey(chat, options.recoveryKey, mod);
	try {
		const stored = await readStored();
		if (!stored) throw new BackupError('none');
		// A backup sealed under an older recovery key cannot be opened with this one: say so.
		const madeAt = seqOfSalt(fromBase64(stored.kdf_salt));
		if (madeAt !== null && madeAt < seq) throw new BackupError('older_backup');
		let opened: { pins: unknown; messages: string[] };
		const backupKey = mod.archive_backup_key(checked);
		try {
			const bytes = await downloadBlob(stored.blob_url);
			opened = JSON.parse(
				mod.archive_open_backup(backupKey, fromBase64(stored.kdf_salt), bytes)
			) as typeof opened;
		} catch (e) {
			if (e instanceof LinkError && e.kind === 'unreachable') throw new BackupError('unreachable');
			throw new BackupError('unreadable');
		} finally {
			backupKey.fill(0);
		}
		let pins;
		try {
			pins = checkedPins(opened.pins);
			// A version of the archive not known here is refused before anything is written.
			if (Array.isArray(opened.messages)) checkArchive(opened.messages);
		} catch {
			throw new BackupError('unreadable');
		}
		// The own key is pinned from the seed this device proved, not from the backup.
		delete pins[chat.userId];
		// 1. The pins go in first.
		const merged = await mergePins(chat.store, pins);
		if (merged.conflicts.length > 0)
			throw new BackupError('pins_disagree', { users: merged.conflicts });
		// 2. Only now is a directory read, and measured against them.
		const held = await readPins(chat.store);
		const others = Object.keys(held).filter((u) => u !== chat.userId);
		const directories = await chat.directories(others, false);
		const { changed } = await updatePins(chat.store, directories, chat.module);
		const off = changed.filter((c) => c.kind !== 'rotated').map((c) => c.user_id);
		if (off.length > 0) throw new BackupError('pins_disagree', { users: off });
		// 3. The history.
		const lines = (Array.isArray(opened.messages) ? opened.messages : []).filter((l) => !isMeta(l));
		const out = await importLines(chat, lines);
		return { ...out, pins: Object.keys(pins).length };
	} finally {
		checked.fill(0);
	}
}

// Whether this device holds chats or pins of other users, so a restore asks once first.
async function holdsState(chat: Chat): Promise<boolean> {
	const index = await readRecord(chat.store, 'chat_index', () => ({ ids: [] as string[] }));
	if (index.ids.length > 0) return true;
	const pins = await readPins(chat.store);
	return Object.keys(pins).some((u) => u !== chat.userId);
}
