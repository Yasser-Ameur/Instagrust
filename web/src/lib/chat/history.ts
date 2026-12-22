// Linking a device by code and carrying the history (DESIGN 4.10.9, DECISIONS Revision 65).
//
// New device B registers, then makes a key pair for this one link and shows a code: its id, the
// public key of that pair, B's signature over that public key made with its device key, that
// device key, the origin of this app and the end of the code's life. The private key stays in B's
// page. Existing device A reads the code, checks B is a pending device of the same user with that
// very signature key and that the signature is B's over this public key, device id and origin,
// certifies B with a step up, seals the seed, the pins and the history to the public key (HPKE,
// the info naming both device ids and the origin), sends the archive through the server, and
// performs the pending adds. A code whose public key anyone else put there fails the signature
// and nothing is sent. B opens the
// archive with its private key and keeps nothing until the seed in it is the seed of the key the
// server serves. The code holds nothing secret: a photograph of it opens no archive.
//
// The same history lines, the same upload and the same pin merge serve the backup (backup.ts).

import { ApiFailure, api } from '#lib/api/client.ts';
import type { OwnDevice, PendingAdd } from '#lib/api/types.ts';
import { GENERIC } from '#lib/auth/errors.ts';
import { IdentityStoreError, saveIdentitySeed } from '#lib/identity/store.ts';
import { UploadFailure, uploadFile } from '#lib/media/upload.ts';
import type { Chat, LogEntry } from './conversations.ts';
import {
	DEVICE,
	DeviceError,
	MLS_STATE,
	deviceFailure,
	listDevices,
	matches,
	ownDirectory,
	putCertificate,
	readDevice,
	readEscrow,
	registerDevice,
	revokeDevice,
	withSeed,
	type DeviceIO
} from './device.ts';
import { readNameMessage, takeName } from './group_name.ts';
import { upkeepKeyPackages } from './keypackages.ts';
import { chatModule, fromBase64, toBase64, type ChatModule } from './mls.ts';
import { commitmentOf, linkDigits, randomNonce, sameBytes } from './link_sas.ts';
import { ownKeyDirectory, pinOwn, PINS, readPins, type Pins } from './pins.ts';
import { MAX_TEXT } from './send.ts';
import type { ChatStore } from './store.ts';
import { readRecord } from './warnings.ts';

// The calls of the sn-mls module the archives use (DESIGN 4.2.14, module `archive`).
export type ArchiveModule = ChatModule & {
	// The new device signs its link public key with its device key pair (64 bytes), naming its id
	// the origin and the end of the code's life (ms); the other device checks the signature under
	// the key the server lists.
	archive_sign_link_key(
		keypair: Uint8Array,
		deviceId: string,
		origin: string,
		expiresAtMs: bigint,
		linkPublic: Uint8Array
	): Uint8Array;
	archive_verify_link_key(
		signatureKey: Uint8Array,
		deviceId: string,
		origin: string,
		expiresAtMs: bigint,
		linkPublic: Uint8Array,
		signature: Uint8Array
	): boolean;
	// The 32 byte private key, then the 32 byte public key, of one link.
	archive_new_link_keys(): Uint8Array;
	archive_seal_link_to(
		recipientPublic: Uint8Array,
		targetDevice: string,
		sourceDevice: string,
		origin: string,
		identitySeed: Uint8Array,
		identitySeq: bigint,
		pinsJson: string,
		messagesJson: string
	): Uint8Array;
	// {"identity_seed":"<b64>","identity_seq":int,"pins":Pins,"messages":["..."]}
	archive_open_link_with(
		privateKey: Uint8Array,
		targetDevice: string,
		sourceDevice: string,
		origin: string,
		ciphertext: Uint8Array
	): string;
	// The key a backup device keeps, derived from the recovery key; it cannot open the escrow.
	archive_backup_key(recoveryKey: Uint8Array): Uint8Array;
	archive_seal_backup(
		backupKey: Uint8Array,
		kdfSalt: Uint8Array,
		pinsJson: string,
		messagesJson: string
	): Uint8Array;
	// {"pins":Pins,"messages":["..."]}
	archive_open_backup(backupKey: Uint8Array, kdfSalt: Uint8Array, ciphertext: Uint8Array): string;
	archive_new_backup_salt(): Uint8Array;
};

export async function archiveModule(chat: Chat): Promise<ArchiveModule> {
	return (await chat.module()) as ArchiveModule;
}

// ------------------------------------------------------------------------------ the code

// A code lives 10 minutes. It holds no secret (Revision 65, amended, and 67).
export const LINK_TTL_MS = 10 * 60_000;
// The code is about 270 characters; anything over this is not one.
export const LINK_MAX_CHARS = 400;
// How far ahead of the clock an expiry may lie before the code is called made up.
const CLOCK_SKEW_MS = 60_000;
// How long B waits, active and with no record, before it says the link did not finish.
export const STALLED_AFTER_MS = 60_000;
// How long A waits for B's reveal before it stops and counts the attempt as failed (Revision 77): a server that withholds it on a mismatch must look like what it is.
export const REVEAL_WAIT_MS = 60_000;
export const ADD_ROUNDS = 6;
const ADD_WAIT_MS = 3_000;

export type LinkErrorKind =
	| 'malformed'
	| 'too_long'
	| 'other_origin'
	| 'expired'
	| 'old_code'
	| 'key_mismatch'
	| 'bad_signature'
	| 'not_pending'
	| 'own_code'
	| 'stale'
	| 'bad_archive'
	| 'already_linked'
	| 'removed'
	| 'pins'
	| 'upload'
	| 'quota'
	| 'unreachable'
	| 'refused'
	| 'not_compared'
	| 'bad_reveal'
	| 'no_answer'
	| 'too_many'
	| 'too_many_account'
	| 'ended'
	| 'same_code'
	| 'stopped';

// The account's hour of hellos is used up: only time helps, so the sentence says how long (whole
// minutes, rounded up) and does not offer the removal that the other limit does.
export function waitSentence(seconds: number): string {
	const minutes = Math.max(1, Math.ceil(seconds / 60));
	return `This account started too many comparisons in the last hour, so the server takes no more for at most ${minutes} ${minutes === 1 ? 'minute' : 'minutes'}. Nothing was sent. Removing the new device will not help. Wait, then try again.`;
}

export const LINK_SENTENCES: Record<LinkErrorKind, string> = {
	malformed: 'That is not a link code from this app. Check that you copied the whole code.',
	too_long: 'That is too long to be a link code. Check that you copied only the code.',
	other_origin:
		'That code was made for another site, so it was not used. Show a code made on this site and try again.',
	expired: 'That code has run out. Ask the other device to show a new code.',
	old_code:
		'That code was made by an older version of the app and no longer works. Show a new code on the new device and try again.',
	key_mismatch:
		'The device in that code is not the one the server lists, so nothing was linked. Show a new code on the new device and try again.',
	bad_signature:
		'The code does not match the device it names, so nothing was sent. Show a new code on the new device and try again.',
	not_pending:
		'That device is not waiting to be linked. Show a new code on the new device and try again.',
	own_code: 'That is the code of this device. Scan the code shown on the new device instead.',
	stale:
		'The chat key in the transfer is not the one your account uses now, so nothing was stored. Remove this device and start over, then link it again.',
	bad_archive:
		'The transfer could not be opened by this device, so nothing was stored. Remove this device and start over, then link it again.',
	already_linked: 'This device is already linked to your account.',
	removed: 'This device was removed from your account. Reload the page to start again.',
	pins: 'The transfer holds chat keys that differ from the ones this browser already trusts, so the history was not added.',
	upload: 'The history could not be sent. Check your connection and try again.',
	quota:
		'Your storage on the server is full, so the history cannot be sent. Free some space and try again.',
	unreachable: 'The server could not be reached. Check your connection and try again.',
	refused: 'The server did not accept the transfer. Reload the page and try again.',
	not_compared:
		'Compare the code on both devices first. Nothing was sent. Tick the box when the codes are the same.',
	bad_reveal:
		'The other device did not answer as the device in the code. Nothing was sent. Remove the device you do not know from your devices, then try again.',
	no_answer:
		'The other device did not answer. Nothing was sent. Start again from the other device.',
	too_many:
		'Too many comparisons were started for this device. Nothing was sent. Open your devices, remove the new device, sign in on it again and link it from there. Removing it changes the chat key, and you will be shown a new recovery kit.',
	too_many_account: waitSentence(60),
	ended:
		'This comparison ended, because the other device made a new code or another window of this app started one. Nothing was sent. Scan the code the other device shows now.',
	same_code:
		'A comparison was already started for this code, and a code is used for one comparison only. Ask the other device to show a new code. If it still shows the same one, reload that page.',
	stopped:
		'The comparison was stopped. A new code is shown here: scan it again from the other device.'
};

export class LinkError extends Error {
	kind: LinkErrorKind;
	// Seconds the server asked to wait, for the refusal that only time ends.
	retryAfterS: number | null;
	constructor(
		kind: LinkErrorKind,
		sentence: string = LINK_SENTENCES[kind],
		retryAfterS: number | null = null
	) {
		super(sentence);
		this.name = 'LinkError';
		this.kind = kind;
		this.retryAfterS = retryAfterS;
	}
}

// Whether the new device goes on asking after this failure: a request that did not get through,
// a busy server or a rate limit passes, anything else (a bad archive, a removed device) does not.
export function keepsAsking(e: unknown): boolean {
	if (e instanceof LinkError) return e.kind === 'unreachable' || e.kind === 'refused';
	if (e instanceof DeviceError) return ['unreachable', 'busy', 'rate'].includes(e.kind);
	return false;
}

// Whether a failure leaves the new device active, with no seed and no record to wait for: the
// transfer came and was spent, and this device cannot use it. The page then stops asking and offers
// the removal that starts over, which is what the sentence says.
export function needsStartOver(e: unknown): boolean {
	return e instanceof LinkError && (e.kind === 'bad_archive' || e.kind === 'stale');
}

// The sentence for any failure of the linking or backup code: its own words when it has them.
export function failureSentence(e: unknown): string {
	return e instanceof Error && ['LinkError', 'DeviceError', 'BackupError'].includes(e.name)
		? e.message
		: GENERIC;
}

export type LinkPayload = {
	deviceId: string;
	// The public key of the new device's link pair, 32 bytes.
	publicKey: Uint8Array;
	// The new device's signature over that key, 64 bytes.
	signature: Uint8Array;
	signatureKey: string;
	origin: string;
	expiresAt: number;
	// What the new device committed to, 16 bytes: the hash of the value it reveals later.
	commitment: Uint8Array;
};

const COMMIT_TEXT = /^[A-Za-z0-9+/]{22}==$/;
const KEY_TEXT = /^[A-Za-z0-9+/]{43}=$/;
const ID_TEXT = /^[1-9][0-9]{0,19}$/;
const SIGNATURE_TEXT = /^[A-Za-z0-9+/]{86}==$/;
const FIELDS = ['c', 'd', 'g', 'k', 'o', 'p', 'x'];
// The six fields of the build before the code comparison, which had no commitment.
const NO_COMMIT_FIELDS = ['d', 'g', 'k', 'o', 'p', 'x'];
// The five fields of the first build, whose code carried a secret in `s` and no public key.
const OLD_FIELDS = ['d', 'k', 'o', 's', 'x'];

export function makeLinkCode(input: {
	deviceId: string;
	publicKey: Uint8Array;
	signature: Uint8Array;
	signatureKey: string;
	origin: string;
	now: number;
	commitment: Uint8Array;
}): string {
	return JSON.stringify({
		c: toBase64(input.commitment),
		d: input.deviceId,
		p: toBase64(input.publicKey),
		g: toBase64(input.signature),
		k: input.signatureKey,
		o: input.origin,
		x: input.now + LINK_TTL_MS
	});
}

// Reads what a person typed, pasted or scanned. Nothing but the six fields, of the right kind, for
// this origin, before its end. A code of the first build, which carried a secret, is refused with
// its own sentence.
export function parseLinkCode(
	raw: string,
	ctx: { origin: string; now: () => number }
): LinkPayload {
	const text = raw.trim();
	if (text.length > LINK_MAX_CHARS) throw new LinkError('too_long');
	let value: unknown;
	try {
		value = JSON.parse(text);
	} catch {
		throw new LinkError('malformed');
	}
	if (typeof value !== 'object' || value === null || Array.isArray(value))
		throw new LinkError('malformed');
	const v = value as Record<string, unknown>;
	const names = Object.keys(v).sort().join();
	if (names === OLD_FIELDS.join() || names === NO_COMMIT_FIELDS.join())
		throw new LinkError('old_code');
	if (names !== FIELDS.join()) throw new LinkError('malformed');
	if (
		typeof v.c !== 'string' ||
		!COMMIT_TEXT.test(v.c) ||
		typeof v.d !== 'string' ||
		!ID_TEXT.test(v.d) ||
		typeof v.p !== 'string' ||
		!KEY_TEXT.test(v.p) ||
		typeof v.g !== 'string' ||
		!SIGNATURE_TEXT.test(v.g) ||
		typeof v.k !== 'string' ||
		!KEY_TEXT.test(v.k) ||
		typeof v.o !== 'string' ||
		typeof v.x !== 'number' ||
		!Number.isSafeInteger(v.x)
	)
		throw new LinkError('malformed');
	if (v.o !== ctx.origin) throw new LinkError('other_origin');
	const now = ctx.now();
	if (now > v.x) throw new LinkError('expired');
	if (v.x > now + LINK_TTL_MS + CLOCK_SKEW_MS) throw new LinkError('malformed');
	return {
		deviceId: v.d,
		publicKey: fromBase64(v.p),
		signature: fromBase64(v.g),
		signatureKey: v.k,
		origin: v.o,
		expiresAt: v.x,
		commitment: fromBase64(v.c)
	};
}

export type LinkIO = DeviceIO & {
	// The origin of this app; the page's own by default.
	origin?: string;
	// A wait, replaceable in tests.
	sleep?: (ms: number) => Promise<void>;
};

const originOf = (io: LinkIO): string => io.origin ?? globalThis.location?.origin ?? '';
const nowOf = (io: LinkIO): number => (io.now ?? Date.now)();
const wait = (io: LinkIO, ms: number): Promise<void> =>
	io.sleep ? io.sleep(ms) : new Promise((resolve) => setTimeout(resolve, ms));

// -------------------------------------------------------------------------------- pins

const PIN_KEY = /^[A-Za-z0-9+/]{43}=$/;

// The pins of an archive, checked: a decimal user id, a 32 byte key, a seq of 1 to 2^32.
export function checkedPins(value: unknown): Pins {
	if (typeof value !== 'object' || value === null || Array.isArray(value))
		throw new LinkError('bad_archive');
	const out: Pins = {};
	for (const [user, pin] of Object.entries(value)) {
		const p = pin as { identity_key?: unknown; seq?: unknown };
		if (
			!ID_TEXT.test(user) ||
			typeof p?.identity_key !== 'string' ||
			!PIN_KEY.test(p.identity_key) ||
			typeof p.seq !== 'number' ||
			!Number.isInteger(p.seq) ||
			p.seq < 1 ||
			p.seq > 2 ** 32
		)
			throw new LinkError('bad_archive');
		out[user] = { identity_key: p.identity_key, seq: p.seq };
	}
	return out;
}

const ATTEMPTS = 8;

// Adds the pins an archive carries to the ones this device holds. A pin only the archive has is
// added; a user the device pins to another key is a conflict, and the device keeps its own pin.
export async function mergePins(
	store: ChatStore,
	restored: Pins
): Promise<{ conflicts: string[] }> {
	const text = new TextDecoder();
	const encode = new TextEncoder();
	for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
		const held = await store.read(PINS);
		const current = held ? (JSON.parse(text.decode(held.bytes)) as Pins) : {};
		const next: Pins = { ...current };
		const conflicts: string[] = [];
		for (const [user, pin] of Object.entries(restored)) {
			if (!current[user]) next[user] = pin;
			else if (current[user].identity_key !== pin.identity_key) conflicts.push(user);
		}
		if (JSON.stringify(next) === JSON.stringify(current)) return { conflicts };
		if (await store.putIf(PINS, encode.encode(JSON.stringify(next)), held?.version ?? null))
			return { conflicts };
	}
	throw new Error('the pins kept changing under this tab');
}

// ---------------------------------------------------------------------------- the history

type Line = {
	conversation_id: string;
	group_id: string;
	seq: number;
	sender: { user_id: string; device_id: string };
	ts: number;
	body: { v: 1; type: 'text'; id: string; ts: number; text: string };
};

// The archive names the version of its lines in a line of its own, written first. Version 2 adds
// one name record for each named group; an archive with no such line is version 1 (texts only). A
// version this code does not know is refused whole: what it might carry cannot be read safely.
const ARCHIVE = 'sn_archive';
const ARCHIVE_VERSION = 2;

// Whether the lines carry name records, or throws when they name a version not known here.
export function checkArchive(lines: string[]): { names: boolean } {
	let names = false;
	for (const raw of lines) {
		if (!raw.includes(`"${ARCHIVE}"`)) continue;
		let o: unknown;
		try {
			o = JSON.parse(raw);
		} catch {
			continue;
		}
		if (typeof o !== 'object' || o === null || !(ARCHIVE in o)) continue;
		const v = (o as Record<string, unknown>)[ARCHIVE];
		if (typeof v !== 'object' || v === null || (v as { v?: unknown }).v !== ARCHIVE_VERSION)
			throw new LinkError('bad_archive');
		names = true;
	}
	return { names };
}

// The name a group holds, as one line of the archive: the place of the rename that set it in
// `seq` and its sender in `sender`, the fields a text line has, with the rename as the body.
type NameLine = {
	conversation_id: string;
	group_id: string;
	seq: number;
	sender: { user_id: string | null; device_id: string };
	ts: number;
	body: { v: 1; type: 'group.rename'; id: string; ts: number; name: string };
};

// One line for every text the log of every conversation holds, then one name record for every
// named group. The log keeps no sender device, so another user's message names device "0"; the
// importer ignores the field.
export async function exportLines(chat: Chat): Promise<string[]> {
	const index = await readRecord(chat.store, 'chat_index', () => ({ ids: [] as string[] }));
	const lines: string[] = [JSON.stringify({ [ARCHIVE]: { v: ARCHIVE_VERSION } })];
	for (const id of index.ids) {
		const rec = await chat.rec(id);
		const { entries } = await chat.readLog(id, Number.MAX_SAFE_INTEGER);
		for (const e of entries) {
			if (e.kind !== 'text') continue;
			const line: Line = {
				conversation_id: id,
				group_id: rec.groupId ?? '',
				seq: e.seq,
				sender: { user_id: e.user ?? chat.userId, device_id: e.own ? chat.deviceId : '0' },
				ts: e.ts,
				body: { v: 1, type: 'text', id: e.id, ts: e.ts, text: e.text }
			};
			lines.push(JSON.stringify(line));
		}
		if (rec.peer === null && rec.name !== null && rec.nameAt >= 1) {
			const named: NameLine = {
				conversation_id: id,
				group_id: rec.groupId ?? '',
				seq: rec.nameAt,
				sender: { user_id: rec.nameBy, device_id: '0' },
				ts: 0,
				body: { v: 1, type: 'group.rename', id: '0'.repeat(32), ts: 0, name: rec.name }
			};
			lines.push(JSON.stringify(named));
		}
	}
	return lines;
}

const HEX32 = /^[0-9a-f]{32}$/;

function readLine(chat: Chat, raw: string): { id: string; entry: LogEntry } | null {
	let v: Partial<Line> | null;
	try {
		v = JSON.parse(raw) as Partial<Line>;
	} catch {
		return null;
	}
	const body = v?.body;
	if (
		!v ||
		typeof v.conversation_id !== 'string' ||
		!ID_TEXT.test(v.conversation_id) ||
		!Number.isSafeInteger(v.seq) ||
		(v.seq as number) < 0 ||
		!Number.isSafeInteger(v.ts) ||
		typeof v.sender?.user_id !== 'string' ||
		!ID_TEXT.test(v.sender.user_id) ||
		!body ||
		body.type !== 'text' ||
		typeof body.id !== 'string' ||
		!HEX32.test(body.id) ||
		typeof body.text !== 'string' ||
		body.text.length > MAX_TEXT
	)
		return null;
	return {
		id: v.conversation_id,
		entry: {
			seq: v.seq as number,
			id: body.id,
			user: v.sender.user_id,
			ts: v.ts as number,
			own: v.sender.user_id === chat.userId,
			kind: 'text',
			text: body.text
		}
	};
}

// A name record, read with the rule a received rename is read with: null when the line is not one,
// 'bad' when it is one that breaks the rules.
function readNameLine(
	raw: string
): { id: string; seq: number; by: string | null; name: string } | 'bad' | null {
	if (!raw.includes('"group.rename"')) return null;
	let v: Partial<NameLine> | null;
	try {
		v = JSON.parse(raw) as Partial<NameLine>;
	} catch {
		return null;
	}
	const body = v?.body as Record<string, unknown> | undefined;
	if (!v || !body || typeof body !== 'object' || body.type !== 'group.rename') return null;
	const by = v.sender?.user_id ?? null;
	const named = readNameMessage(body);
	if (
		typeof v.conversation_id !== 'string' ||
		!ID_TEXT.test(v.conversation_id) ||
		!Number.isSafeInteger(v.seq) ||
		(v.seq as number) < 1 ||
		(by !== null && (typeof by !== 'string' || !ID_TEXT.test(by))) ||
		named === null ||
		named === 'bad' ||
		named.kind !== 'rename' ||
		named.name === null
	)
		return 'bad';
	return { id: v.conversation_id, seq: v.seq as number, by, name: named.name };
}

// Puts the lines of an archive into the logs, skipping the lines that do not validate and the
// messages the log already holds (by id or seq). A name record is kept for a group only when its
// place is above the one the device holds; it makes no line. An archive of a version not known
// here is refused before anything is written.
export async function importLines(
	chat: Chat,
	lines: string[]
): Promise<{ imported: number; skipped: number }> {
	const { names: carriesNames } = checkArchive(lines);
	const byConversation = new Map<string, LogEntry[]>();
	const named: NonNullable<ReturnType<typeof readNameLine> & object>[] = [];
	let skipped = 0;
	for (const raw of lines) {
		const name = readNameLine(raw);
		if (name !== null) {
			if (name === 'bad' || !carriesNames) skipped += 1;
			else named.push(name);
			continue;
		}
		const got = readLine(chat, raw);
		if (!got) {
			skipped += 1;
			continue;
		}
		const list = byConversation.get(got.id) ?? [];
		list.push(got.entry);
		byConversation.set(got.id, list);
	}
	let imported = 0;
	for (const [id, entries] of byConversation) {
		const { entries: held } = await chat.readLog(id, Number.MAX_SAFE_INTEGER);
		const ids = new Set(held.map((e) => e.id));
		const seqs = new Set(held.filter((e) => e.seq > 0).map((e) => e.seq));
		const fresh = entries.filter((e) => !ids.has(e.id) && !(e.seq > 0 && seqs.has(e.seq)));
		if (fresh.length === 0) continue;
		await chat.appendLog(id, fresh);
		imported += fresh.length;
	}
	for (const n of named) {
		const rec = await chat.rec(n.id);
		// A name means nothing in a direct conversation, and one the device already outranks is left.
		if (rec.peer !== null) {
			skipped += 1;
			continue;
		}
		if (n.seq <= rec.nameAt) continue;
		await chat.update(n.id, (r) => {
			if (r.peer === null) takeName(r, n.name, n.seq, n.by);
		});
	}
	return { imported, skipped };
}

// ---------------------------------------------------------------------- upload, download

// Uploads archive bytes as a ciphertext purpose and answers the blob name.
export async function uploadArchive(
	bytes: Uint8Array,
	purpose: 'history_archive' | 'backup'
): Promise<string> {
	try {
		const out = await uploadFile(new Blob([bytes as BlobPart]), purpose, () => {});
		if (!out.blob) throw new LinkError('upload');
		return out.blob;
	} catch (e) {
		if (e instanceof LinkError) throw e;
		if (e instanceof UploadFailure) {
			if (e.kind === 'quota_daily' || e.kind === 'quota_total') throw new LinkError('quota');
			if (e.kind === 'network' || e.kind === 'server' || e.kind === 'unavailable')
				throw new LinkError('upload');
		}
		throw new LinkError('upload');
	}
}

export async function downloadBlob(url: string): Promise<Uint8Array> {
	let response: Response;
	try {
		response = await fetch(url, { cache: 'no-store', credentials: 'same-origin' });
	} catch {
		throw new LinkError('unreachable');
	}
	if (!response.ok) throw new LinkError('unreachable');
	return new Uint8Array(await response.arrayBuffer());
}

// ------------------------------------------------------------------------ B, the new device

export type LinkOffer = {
	code: string;
	deviceId: string;
	expiresAt: number;
	// The private key of this link's pair. It lives in this page only and is zeroed when the archive
	// was opened.
	privateKey: Uint8Array;
	// Whether B has seen itself active, when, and whether it stocked its key packages.
	seenActiveAt: number | null;
	stocked: boolean;
	// The random value this device commits to in its code and reveals after it shows its digits.
	nonceB: Uint8Array;
	// The first hello this device saw, and what it computed from it (Revision 77). Later hellos are
	// ignored, so the other side cannot choose its value after B revealed.
	hello: { sourceId: string; sourceKey: string; nonceA: Uint8Array } | null;
	digits: string | null;
	revealed: boolean;
	// The identity key and sequence the digits were computed with: the archive is kept only for these.
	expected: { key: string; seq: number } | null;
};

// Registers this browser when it is not, and makes a code for it. Every call makes a new secret.
export async function createLinkOffer(store: ChatStore, io: LinkIO): Promise<LinkOffer> {
	let device = await registerDevice(store, io);
	let row = (await listDevices()).find((d) => d.id === device.deviceId);
	if (!row || row.state === 'revoked') {
		// The server dropped this device (an old one, or one removed): register anew.
		await store.remove(DEVICE);
		await store.remove(MLS_STATE);
		device = await registerDevice(store, io);
		row = (await listDevices()).find((d) => d.id === device.deviceId);
	}
	if (!row) throw new LinkError('removed');
	if (row.state === 'active') throw new LinkError('already_linked');
	// A new code starts a new comparison: the hello and the reveal of an earlier one go, or a stored
	// reveal would refuse the next hello. A failure here is not the person's to see; the hello
	// would be refused and A would say to start again.
	await api<void>('DELETE', `/devices/${device.deviceId}/link-hello`).catch(() => {});
	const mod = (await (io.module ?? chatModule)()) as ArchiveModule;
	let keys: Uint8Array;
	try {
		keys = mod.archive_new_link_keys();
	} catch {
		throw new DeviceError('module');
	}
	const privateKey = keys.slice(0, 32);
	const publicKey = keys.slice(32, 64);
	const nonceB = randomNonce();
	const commitment = await commitmentOf(nonceB);
	keys.fill(0);
	// The device key pair that signs is the one the server lists for this device; it stays in this
	// browser's store and only the signature leaves.
	let signature: Uint8Array;
	const pair = fromBase64(device.keypair);
	const now = nowOf(io);
	const expiresAt = now + LINK_TTL_MS;
	try {
		signature = mod.archive_sign_link_key(
			pair,
			device.deviceId,
			originOf(io),
			BigInt(expiresAt),
			publicKey
		);
	} catch {
		throw new DeviceError('module');
	} finally {
		pair.fill(0);
	}
	return {
		code: makeLinkCode({
			deviceId: device.deviceId,
			publicKey,
			signature,
			signatureKey: device.publicKey,
			origin: originOf(io),
			now,
			commitment
		}),
		deviceId: device.deviceId,
		expiresAt,
		privateKey,
		seenActiveAt: null,
		stocked: false,
		nonceB,
		hello: null,
		digits: null,
		revealed: false,
		expected: null
	};
}

// The new device is active and holds no seed: the link did not finish, or the page was reloaded
// while it waited and lost the private key the archive is sealed to. The one way on is to remove
// this unfinished device, which ends its session, and register again.
export async function startOver(store: ChatStore): Promise<void> {
	const rec = await readDevice(store);
	if (rec?.deviceId) await revokeDevice(rec.deviceId, { own: true, password: null });
	await store.remove(DEVICE);
	await store.remove(MLS_STATE);
}

// `stalled` is true when the device has been active for a minute and no record has come: the link
// did not finish on the other device, or never will. The wait goes on either way.
export type LinkReceipt =
	{ state: 'waiting'; stalled: boolean } | { state: 'done'; imported: number; skipped: number };

// The hello this device latched is gone and no certificate came: the comparison was stopped, by
// the row's five minutes or by anything else. What it computed is dropped and the page makes a new
// code. A device that became active in the meantime is not stopped, it is linked.
async function helloWentAway(offer: LinkOffer): Promise<void> {
	const row = (await listDevices()).find((d) => d.id === offer.deviceId);
	if (row?.state !== 'pending') return;
	offer.hello = null;
	offer.digits = null;
	offer.expected = null;
	offer.revealed = false;
	throw new LinkError('stopped');
}

// The first look for A's hello. It computes the digits from the first one it finds, keeps them on
// the offer for the page to show, and only then reveals its value; a later look retries a reveal
// that did not get through. A hello that is not for this code is deleted, so the device that made
// it is told; a hello that replaced the one this device latched ends the comparison here, because
// a second hello after a reveal would let the other side choose its value after it saw B's.
export async function lookForHello(offer: LinkOffer, io: LinkIO): Promise<void> {
	let got: { source_device_id: string; source_signature_key: string; nonce_a: string; c: string };
	try {
		got = await api('GET', `/devices/${offer.deviceId}/link-hello`);
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 404) {
			if (offer.hello) await helloWentAway(offer);
			return;
		}
		throw deviceFailure(e);
	}
	// B's own device key and link key, as its code names them.
	const code = JSON.parse(offer.code) as { p: string; k: string; c: string };
	if (offer.hello) {
		if (got.c !== code.c || got.nonce_a !== toBase64(offer.hello.nonceA))
			await helloWentAway(offer);
	} else {
		if (!got.nonce_a) throw new LinkError('bad_archive');
		// A hello made for another code (an earlier one of this device) is not for this one.
		if (got.c !== code.c) {
			await api<void>('DELETE', `/devices/${offer.deviceId}/link-hello`).catch(() => {});
			return;
		}
		const served = await readEscrow(io.userId);
		offer.digits = await linkDigits({
			aKey: fromBase64(got.source_signature_key),
			bKey: fromBase64(code.k),
			linkKey: fromBase64(code.p),
			origin: originOf(io),
			expiresAt: offer.expiresAt,
			identityKey: fromBase64(served.key),
			identitySeq: served.seq,
			nonceA: fromBase64(got.nonce_a),
			nonceB: offer.nonceB
		});
		offer.expected = { key: served.key, seq: served.seq };
		offer.hello = {
			sourceId: got.source_device_id,
			sourceKey: got.source_signature_key,
			nonceA: fromBase64(got.nonce_a)
		};
	}
	if (offer.revealed) return;
	try {
		await api<void>('PUT', `/devices/${offer.deviceId}/link-reveal`, {
			nonce_b: toBase64(offer.nonceB),
			nonce_a: toBase64(offer.hello!.nonceA)
		});
	} catch (e) {
		// The hello changed between the two requests: the next look finds it and stops.
		if (e instanceof ApiFailure && e.status === 409) return;
		throw deviceFailure(e);
	}
	offer.revealed = true;
}

type Held = { blob_url: string; byte_size: number; source_device_id: string };

// One look for the archive. Waiting while A has not sent it; done when it was opened and kept. It
// throws without storing anything when it cannot be trusted.
export async function receiveLink(
	store: ChatStore,
	chat: Chat,
	offer: LinkOffer,
	io: LinkIO
): Promise<LinkReceipt> {
	const now = nowOf(io);
	const row = (await listDevices()).find((d) => d.id === offer.deviceId);
	if (!row || row.state === 'revoked') throw new LinkError('removed');
	if (row.state === 'pending') {
		await lookForHello(offer, io);
		return { state: 'waiting', stalled: false };
	}
	// A device that never showed digits keeps nothing: no person compared anything for it.
	if (!offer.expected) throw new LinkError('stale');
	offer.seenActiveAt ??= now;
	if (!offer.stocked) {
		await upkeepKeyPackages(store, { ...io, deviceId: offer.deviceId });
		offer.stocked = true;
	}
	let held: Held;
	try {
		held = await api<Held>('GET', `/devices/${offer.deviceId}/history`);
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 404) {
			// The server answers alike for a record that has not come and one that is gone, and only
			// this device's own session can ask, so nothing says someone took it. It is a wait.
			return { state: 'waiting', stalled: now - offer.seenActiveAt > STALLED_AFTER_MS };
		}
		throw deviceFailure(e);
	}
	// The history must come from the device whose hello was compared: another device that
	// certified this one is not the one the person compared the codes with.
	if (offer.hello && held.source_device_id !== offer.hello.sourceId) throw new LinkError('stale');
	const bytes = await downloadBlob(held.blob_url);
	const mod = (await (io.module ?? chat.module)()) as ArchiveModule;
	let opened: { identity_seed: string; identity_seq: number; pins: unknown; messages: string[] };
	try {
		opened = JSON.parse(
			mod.archive_open_link_with(
				offer.privateKey,
				offer.deviceId,
				held.source_device_id,
				originOf(io),
				bytes
			)
		);
	} catch {
		throw new LinkError('bad_archive');
	}
	const pins = checkedPins(opened.pins);
	// A version of the archive not known here is refused before the seed is stored.
	if (Array.isArray(opened.messages)) checkArchive(opened.messages);
	let seed: Uint8Array | null = null;
	try {
		seed = fromBase64(opened.identity_seed);
		const served = await readEscrow(io.userId);
		// The identity the digits were computed with is the one this device keeps, whatever the
		// server serves now.
		if (
			seed.length !== 32 ||
			served.seq !== opened.identity_seq ||
			served.seq !== offer.expected.seq ||
			served.key !== offer.expected.key ||
			!matches(mod, seed, io.userId, offer.expected.key)
		)
			throw new LinkError('stale');
		try {
			await saveIdentitySeed(io.userId, seed);
		} catch (e) {
			if (e instanceof IdentityStoreError && e.kind === 'conflict')
				throw new DeviceError('conflict');
			throw new DeviceError('store');
		}
		// The seed is stored and was checked against the served key: that key is the own pin, and the
		// archive's own entry is not trusted over it.
		await pinOwn(store, ownKeyDirectory(io.userId, served.key, served.seq));
		delete pins[io.userId];
		const merged = await mergePins(store, pins);
		const lines = Array.isArray(opened.messages) ? opened.messages : [];
		const out =
			merged.conflicts.length > 0
				? { imported: 0, skipped: lines.length }
				: await importLines(chat, lines);
		offer.privateKey.fill(0);
		return { state: 'done', ...out };
	} finally {
		seed?.fill(0);
	}
}

// ---------------------------------------------------------------------- A, the other device

export type LinkTarget = {
	deviceId: string;
	name: string;
	signatureKey: string;
	expiresAt: number;
	// The public key from the code, which the archive is sealed to, and the signature over it.
	publicKey: Uint8Array;
	signature: Uint8Array;
	// True once B was certified, so a retry after a failed upload does not certify twice.
	certified: boolean;
	// The name of the uploaded archive, kept so that a retry sends the same one again.
	blob: string | null;
	// What B committed to in its code (16 bytes), and A's side of the code comparison: its value,
	// the digits once B revealed, and whether the person said they match (Revision 77).
	commitment: Uint8Array;
	nonceA: Uint8Array | null;
	identity: { key: string; seq: number } | null;
	digits: string | null;
	accepted: boolean;
	// When the hello was sent, as this device's clock has it: A waits a minute for the reveal.
	helloAt: number | null;
	// When the pending device was registered, and how many devices wait, as the server lists them.
	registeredAt: string | null;
	pendingCount: number;
};

async function pendingRow(deviceId: string, key: string, allowActive: boolean): Promise<OwnDevice> {
	const row = (await listDevices()).find((d) => d.id === deviceId);
	if (!row || row.state === 'revoked' || (row.state === 'active' && !allowActive))
		throw new LinkError('not_pending');
	if (row.signature_key !== key) throw new LinkError('key_mismatch');
	return row;
}

// Refuses a public key the new device did not sign: the signature must verify under the signature
// key the server lists for it (the caller checked the code's key is that one), over this device id,
// this origin and this public key. Nothing is sent before it passes.
function checkLinkKey(
	mod: ArchiveModule,
	t: {
		deviceId: string;
		signatureKey: string;
		publicKey: Uint8Array;
		signature: Uint8Array;
		expiresAt: number;
	},
	origin: string
): void {
	let ok = false;
	try {
		ok = mod.archive_verify_link_key(
			fromBase64(t.signatureKey),
			t.deviceId,
			origin,
			BigInt(t.expiresAt),
			t.publicKey,
			t.signature
		);
	} catch {
		ok = false;
	}
	if (!ok) throw new LinkError('bad_signature');
}

// Whether the directory says the chat key must change before a new device can join, which a device
// that was removed makes due. The link then needs that change first (rotateWhenDue).
export async function rotationIsDue(userId: string): Promise<boolean> {
	try {
		return (await ownDirectory(userId))?.rotation_due === true;
	} catch {
		return false;
	}
}

// What a scanned or pasted code names, checked against the server's list: this is the step before
// the user confirms, and it sends nothing.
export async function inspectLinkCode(chat: Chat, code: string, io: LinkIO): Promise<LinkTarget> {
	const payload = parseLinkCode(code, { origin: originOf(io), now: () => nowOf(io) });
	if (payload.deviceId === chat.deviceId) throw new LinkError('own_code');
	const row = await pendingRow(payload.deviceId, payload.signatureKey, false);
	checkLinkKey(await archiveModule(chat), payload, payload.origin);
	return {
		deviceId: row.id,
		name: row.name,
		signatureKey: payload.signatureKey,
		expiresAt: payload.expiresAt,
		publicKey: payload.publicKey,
		signature: payload.signature,
		certified: false,
		blob: null,
		commitment: payload.commitment,
		nonceA: null,
		identity: null,
		digits: null,
		accepted: false,
		helloAt: null,
		registeredAt: row.created_at ?? null,
		pendingCount: (await listDevices()).filter((d) => d.state === 'pending').length
	};
}

// The codes A said hello for, as a hash of each commitment: in this page, and in the tab's session
// storage so a reload keeps them. The code itself is never kept.
const SAID_KEY = 'sn.link.said';
const SAID_MAX = 200;
const said = new Set<string>();

async function codeMark(commitment: Uint8Array): Promise<string> {
	const prefix = new TextEncoder().encode('sn link hello v1');
	const joined = new Uint8Array(prefix.length + commitment.length);
	joined.set(prefix);
	joined.set(commitment, prefix.length);
	return toBase64(new Uint8Array(await crypto.subtle.digest('SHA-256', joined)));
}

function savedMarks(): string[] {
	try {
		const parsed: unknown = JSON.parse(sessionStorage.getItem(SAID_KEY) ?? '[]');
		return Array.isArray(parsed) ? parsed.filter((m): m is string => typeof m === 'string') : [];
	} catch {
		return [];
	}
}

function saveMarks(marks: string[]): void {
	try {
		sessionStorage.setItem(SAID_KEY, JSON.stringify(marks.slice(-SAID_MAX)));
	} catch {
		// No session storage: the page memory still holds until it is reloaded.
	}
}

// Records the code as used and answers true, or answers false when it was used already. Nothing
// waits between the check and the write, so two calls in one page cannot both pass.
function markHello(mark: string): boolean {
	const saved = savedMarks();
	if (said.has(mark) || saved.includes(mark)) return false;
	said.add(mark);
	saveMarks([...saved, mark]);
	return true;
}

function unmarkHello(mark: string): void {
	said.delete(mark);
	saveMarks(savedMarks().filter((m) => m !== mark));
}

// A's side of the comparison, step one: it picks its value and tells B it is the device linking it.
// Nothing else leaves. The identity is the one this device holds the seed of.
export async function sayHello(chat: Chat, target: LinkTarget, io: LinkIO): Promise<void> {
	// A chat key that is due to change changes first: a hello made before it would compare the key
	// B is about to refuse, and the archive would never be accepted (Revision 77).
	if (await rotationIsDue(io.userId)) throw new DeviceError('rotation_due');
	const mod = await archiveModule(chat);
	target.identity = await withSeed(io, mod, async (_seed, held) => ({
		key: held.key,
		seq: held.seq
	}));
	target.nonceA = randomNonce();
	target.digits = null;
	target.accepted = false;
	target.helloAt = null;
	// One hello for each code: a server that serves B a hello, keeps B's code and holds the reveal
	// back unless the digits would match must not get a new chance with each rescan of that code.
	const mark = await codeMark(target.commitment);
	if (!markHello(mark)) throw new LinkError('same_code');
	try {
		await api<void>('PUT', `/devices/${target.deviceId}/link-hello`, {
			source_device_id: chat.deviceId,
			nonce_a: toBase64(target.nonceA),
			c: toBase64(target.commitment)
		});
	} catch (e) {
		// An answer from the server says nothing was stored, so the code is not used. A request
		// that got no answer may have been applied, so it stays used.
		if (e instanceof ApiFailure && [403, 404, 409, 429].includes(e.status)) unmarkHello(mark);
		if (e instanceof ApiFailure && e.status === 429 && e.extra?.reason) {
			// The row this device left, with digits on the new device, can no longer be used from
			// here: clear it so the new device stops showing them (a row that is not this device's
			// is refused and nothing changes).
			await api<void>('DELETE', `/devices/${target.deviceId}/link-hello`).catch(() => {});
			if (e.extra.reason === 'link_hellos_account') {
				const wait = e.retryAfter ?? 60;
				throw new LinkError('too_many_account', waitSentence(wait), wait);
			}
			if (e.extra.reason === 'link_hellos') throw new LinkError('too_many');
		}
		// A reveal for an earlier code is stored: B has not made a new one.
		if (e instanceof ApiFailure && e.status === 409) throw new LinkError('no_answer');
		if (e instanceof ApiFailure && (e.status === 403 || e.status === 404))
			throw new LinkError('refused');
		throw deviceFailure(e);
	}
	target.helloAt = nowOf(io);
}

// Step two: B's value, once it has shown its digits. Null while it has not come. A value that does
// not match the commitment in the code is not the device's: it is refused. The comparison is asked
// about for as long as it is on screen: when B made a new code, the row expired or another window
// replaced the hello, it ended and the sentence says so, digits or not.
export async function readReveal(
	chat: Chat,
	target: LinkTarget,
	io: LinkIO
): Promise<string | null> {
	if (!target.nonceA || !target.identity) return null;
	// A minute with no reveal is a stop, whatever the server says after it.
	if (!target.digits && target.helloAt !== null && nowOf(io) - target.helloAt > REVEAL_WAIT_MS)
		throw new LinkError('no_answer');
	let got: { nonce_a: string; nonce_b: string | null };
	try {
		got = await api('GET', `/devices/${target.deviceId}/link-reveal`);
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 404) throw new LinkError('ended');
		throw deviceFailure(e);
	}
	if (got.nonce_a !== toBase64(target.nonceA)) throw new LinkError('ended');
	if (target.digits) return target.digits;
	if (got.nonce_b === null) return null;
	const nonceB = fromBase64(got.nonce_b);
	if (nonceB.length !== 16 || !sameBytes(await commitmentOf(nonceB), target.commitment))
		throw new LinkError('bad_reveal');
	const mine = await readDevice(chat.store);
	if (!mine) throw new LinkError('removed');
	target.digits = await linkDigits({
		aKey: fromBase64(mine.publicKey),
		bKey: fromBase64(target.signatureKey),
		linkKey: target.publicKey,
		origin: originOf(io),
		expiresAt: target.expiresAt,
		identityKey: fromBase64(target.identity.key),
		identitySeq: target.identity.seq,
		nonceA: target.nonceA,
		nonceB
	});
	return target.digits;
}

// A's person chose another code: the hello and whatever B revealed go, and the server gives the
// hello back, so honest tries never use up the device. A failure here is not the person's to see;
// the next hello is refused or replaces the row, and says what to do.
export async function releaseHello(target: LinkTarget): Promise<void> {
	await api<void>('DELETE', `/devices/${target.deviceId}/link-hello`).catch(() => {});
}

// The person said the digits on both screens are the same.
export function acceptDigits(target: LinkTarget): void {
	if (!target.digits) throw new LinkError('not_compared');
	target.accepted = true;
}

// Certifies B with the step up, sends the archive and performs the pending adds. `password` is the
// step up: the password, or null after a passkey step up on this session. The certificate comes
// first, because the server refuses it while a rotation is due and nothing may have been uploaded
// by then; a refusal leaves no archive on the server and the same target goes on after the rotation.
export async function sendLink(
	chat: Chat,
	target: LinkTarget,
	io: LinkIO & { password: string | null }
): Promise<{ adds: 'done' | 'waiting' }> {
	if (nowOf(io) > target.expiresAt && !target.certified) throw new LinkError('expired');
	// Nothing is certified or sealed before the person has said the two screens agree.
	if (!target.accepted) throw new LinkError('not_compared');
	const mod = await archiveModule(chat);
	// The public key is checked again here, for a caller that did not come through the inspection.
	checkLinkKey(mod, target, originOf(io));
	// The device is read again: it must still be the pending one the code named.
	await pendingRow(target.deviceId, target.signatureKey, target.certified);
	await withSeed(io, mod, async (seed, held) => {
		if (!target.certified) {
			await putCertificate(
				io,
				mod,
				seed,
				held,
				{ id: target.deviceId, signature_key: target.signatureKey },
				io.password
			);
			target.certified = true;
		}
		// A retry after B was certified sends the archive already uploaded, or uploads it when the
		// failure came before it was.
		if (!target.blob) {
			const pins = await readPins(chat.store);
			const lines = await exportLines(chat);
			let sealed: Uint8Array;
			try {
				sealed = mod.archive_seal_link_to(
					target.publicKey,
					target.deviceId,
					chat.deviceId,
					originOf(io),
					seed,
					BigInt(held.seq),
					JSON.stringify(pins),
					JSON.stringify(lines)
				);
			} catch {
				throw new DeviceError('module');
			}
			target.blob = await uploadArchive(sealed, 'history_archive');
		}
		try {
			await api<void>('PUT', `/devices/${target.deviceId}/history`, {
				source_device_id: chat.deviceId,
				blob: target.blob
			});
		} catch (e) {
			if (e instanceof ApiFailure && (e.status === 403 || e.status === 404))
				throw new LinkError('refused');
			throw deviceFailure(e);
		}
	});
	return { adds: await performAdds(chat, target.deviceId, io) };
}

// The pending adds for B: this device claims and commits each, asking again for a short while
// because the server makes them when B is certified and B stocks its packages a moment later.
async function performAdds(chat: Chat, deviceId: string, io: LinkIO): Promise<'done' | 'waiting'> {
	for (let round = 0; round < ADD_ROUNDS; round++) {
		await chat.pendingAdds();
		const adds = await api<PendingAdd[]>('GET', `/devices/${chat.deviceId}/pending-adds`);
		if (round >= 1 && !adds.some((a) => a.device_id === deviceId)) return 'done';
		await wait(io, ADD_WAIT_MS);
	}
	return 'waiting';
}
