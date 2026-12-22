// Chat attachments (DESIGN 4.10.7 and 4.10.9). A file is sealed in the browser with the STREAM
// classes of sn-mls under a fresh random key, uploaded as `chat_attachment`, registered with
// POST /attachments, and then named in an MLS application message together with its key and the
// SHA-256 of the ciphertext. The server holds ciphertext only and keeps it for the span the operator set
// (chat.message_retention_days, 30 days unless changed).
//
// On receipt the ciphertext is fetched, its length and SHA-256 are checked against the message,
// and only then is the stream opened; a mismatch, a stream that does not open and a stream that is
// not complete are all "tampered", and nothing of them is returned. Nothing readable (a file name,
// a type, a byte of the file) goes in any request of this module: the upload says
// `application/octet-stream`, and the name and type travel only inside the MLS message.
import { ATTACH } from './words.ts';
import { fromBase64, toBase64 } from './b64.ts';
import { mediaPrefix } from '#lib/media_prefix.ts';
import { keptMeta } from '#lib/meta.ts';

// ---------------------------------------------------------------- the module

type Piece = { update(piece: Uint8Array): Uint8Array; finish(last: Uint8Array): Uint8Array };
export type StreamModule = {
	stream_random_key(): Uint8Array;
	StreamSealer: new (key: Uint8Array) => Piece;
	StreamOpener: new (key: Uint8Array) => Piece;
};

// ---------------------------------------------------------------- the message

export type AttachmentKind = 'image' | 'video' | 'voice' | 'file';

// The `attachment` plaintext of DESIGN 4.10.7 without the thumbhash, which this client does not
// make. `size` is the size of the file, the sealed size follows from it (`sealedSize`).
export type AttachmentRef = {
	kind: AttachmentKind;
	blob: string;
	key: string;
	sha256: string;
	size: number;
	mime: string;
	name: string | null;
	width: number | null;
	height: number | null;
	duration_ms: number | null;
};

const KINDS: AttachmentKind[] = ['image', 'video', 'voice', 'file'];
const CHUNK = 65_536;
export const MAX_SEALED_BYTES = 104_857_600;
export const DAY_MS = 86_400_000;
// The span the server keeps a blob when the operator has not changed it, and what a page uses until
// GET /meta has answered.
export const EXPIRY_MS = 30 * DAY_MS;
// The media host's path for a stored blob (DESIGN 4.6, `handle_path /m/*`). It is the app's own
// origin, which the development proxy and a single host deployment serve, whenever GET /meta has
// not been answered or names no prefix (`attachmentUrl`).
export const MEDIA_PATH = '/m/';

// 16 salt bytes, then every chunk with its 16 byte tag; an empty file is one empty chunk.
export const sealedSize = (n: number): number => 16 + n + 16 * Math.max(1, Math.ceil(n / CHUNK));

const MIME = /^[a-z0-9][a-z0-9!#$&^_.+-]{0,126}\/[a-z0-9][a-z0-9!#$&^_.+-]{0,126}$/;
// What a browser may draw or play from a blob. Anything else is only ever offered as a download.
const IMAGE_OK = new Set(['image/jpeg', 'image/png', 'image/webp', 'image/gif']);
const VIDEO_OK = new Set(['video/mp4', 'video/quicktime', 'video/webm']);
const AUDIO_OK = new Set(['audio/mp4', 'audio/webm', 'audio/ogg', 'audio/aac', 'audio/mpeg']);
// Types a browser runs or renders as a page; they are not sent and never shown.
const ACTIVE = new Set([
	'text/html',
	'application/xhtml+xml',
	'image/svg+xml',
	'text/xml',
	'application/xml',
	'text/javascript',
	'application/javascript'
]);
const ACTIVE_NAME = /\.(html?|xhtml|svg|xml|m?js)$/i;

// A media type reduced to its container, lower case, or '' when it is not one.
export function normType(type: string): string {
	const base = type.split(';')[0].trim().toLowerCase();
	return MIME.test(base) ? base : '';
}

// A name a person can read: no folders, no control or direction characters, at most 120 characters.
export function safeName(raw: string): string | null {
	const leaf = raw.split(/[\\/]/).pop() ?? '';
	const clean = leaf.replace(/[\p{Cc}\p{Cf}]/gu, '').trim();
	if (clean === '' || clean === '.' || clean === '..') return null;
	const chars = [...clean];
	return chars.length <= 120 ? clean : chars.slice(0, 120).join('');
}

export type Described =
	| { ok: true; kind: AttachmentKind; mime: string; name: string | null }
	| { ok: false; reason: 'empty' | 'too_large' | 'type' };

// The limits, applied before anything is sealed or sent (DECISIONS Revision 64).
export function describeFile(
	f: { size: number; type: string; name: string },
	opts: { voice?: boolean } = {}
): Described {
	if (!(f.size > 0)) return { ok: false, reason: 'empty' };
	if (sealedSize(f.size) > MAX_SEALED_BYTES) return { ok: false, reason: 'too_large' };
	const type = normType(f.type);
	if (opts.voice)
		return AUDIO_OK.has(type)
			? { ok: true, kind: 'voice', mime: type, name: null }
			: { ok: false, reason: 'type' };
	if (ACTIVE.has(type) || ACTIVE_NAME.test(f.name.trim())) return { ok: false, reason: 'type' };
	const kind = IMAGE_OK.has(type) ? 'image' : VIDEO_OK.has(type) ? 'video' : 'file';
	return { ok: true, kind, mime: type || 'application/octet-stream', name: safeName(f.name) };
}

// A failure of an attachment that already has its sentence for the screen.
export class Said extends Error {}

export class AttachmentError extends Error {
	reason: 'empty' | 'too_large' | 'type';
	// Whether the thing refused was a voice recording, which has its own words.
	voice: boolean;
	constructor(reason: AttachmentError['reason'], voice = false) {
		super(reason);
		this.name = 'AttachmentError';
		this.reason = reason;
		this.voice = voice;
	}
}

const whole = (v: unknown, max: number): number | null | undefined =>
	v === null || v === undefined
		? null
		: typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= max
			? v
			: undefined;

// An `attachment` message read strictly; anything that does not fit is not an attachment.
export function parseAttachment(o: Record<string, unknown>): AttachmentRef | null {
	if (!KINDS.includes(o.kind as AttachmentKind)) return null;
	if (typeof o.blob !== 'string' || !/^[0-9a-f]{64}\.bin$/.test(o.blob)) return null;
	if (typeof o.sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(o.sha256)) return null;
	if (typeof o.key !== 'string' || !/^[A-Za-z0-9+/]{43}=$/.test(o.key)) return null;
	if (typeof o.size !== 'number' || !Number.isInteger(o.size) || o.size < 0) return null;
	if (sealedSize(o.size) > MAX_SEALED_BYTES) return null;
	if (o.name !== null && o.name !== undefined && typeof o.name !== 'string') return null;
	const width = whole(o.width, 100_000);
	const height = whole(o.height, 100_000);
	const duration = whole(o.duration_ms, 86_400_000);
	if (width === undefined || height === undefined || duration === undefined) return null;
	return {
		kind: o.kind as AttachmentKind,
		blob: o.blob,
		key: o.key,
		sha256: o.sha256,
		size: o.size,
		mime: (typeof o.mime === 'string' && normType(o.mime)) || 'application/octet-stream',
		name: typeof o.name === 'string' ? safeName(o.name) : null,
		width,
		height,
		duration_ms: duration
	};
}

export function attachmentPlain(id: string, ts: number, ref: AttachmentRef): Uint8Array {
	return new TextEncoder().encode(
		JSON.stringify({ v: 1, type: 'attachment', id, ts, ...ref, thumbhash: null })
	);
}

// The short text that stands for an attachment in a list or a pending line.
export function attachmentLabel(ref: AttachmentRef): string {
	if (ref.kind === 'voice') return ATTACH.voice;
	if (ref.name) return ref.name;
	return { image: ATTACH.photo, video: ATTACH.video, file: ATTACH.file, voice: ATTACH.voice }[
		ref.kind
	];
}

// How a received attachment may be shown: a drawn image, a video or an audio player only for a
// kind and a type the browser can play from a blob without running anything; else a download.
export function shownAs(ref: AttachmentRef): AttachmentKind {
	if (ref.kind === 'image' && IMAGE_OK.has(ref.mime)) return 'image';
	if (ref.kind === 'video' && VIDEO_OK.has(ref.mime)) return 'video';
	if (ref.kind === 'voice' && AUDIO_OK.has(ref.mime)) return 'voice';
	return 'file';
}

// Whether a message is older than the server keeps its blob: the span GET /meta gave, else the default.
export const isExpired = (ts: number, now: number): boolean => {
	const days = keptMeta()?.retention?.chat_message_days;
	return now - ts >= (days === undefined ? EXPIRY_MS : days * DAY_MS);
};

// ---------------------------------------------------------------- seal and open

const hex = (b: Uint8Array): string =>
	Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
const sha256 = async (b: Uint8Array): Promise<string> =>
	hex(new Uint8Array(await crypto.subtle.digest('SHA-256', b as BufferSource)));
const SLICE = 256 * 1024;
// A wasm object that `finish` consumed has nothing left to free; one that failed in `update` has.
function freeQuietly(piece: Piece): void {
	try {
		(piece as unknown as { free?: () => void }).free?.();
	} catch {
		// Already consumed.
	}
}

export type Sealed = { blob: Blob; key: string; sha256: string };

// Seals `file` in slices, so the plaintext is never held whole by the module. The sealed blob is
// typed application/octet-stream whatever the file was.
export async function sealAttachment(mod: StreamModule, file: Blob): Promise<Sealed> {
	const key = mod.stream_random_key();
	const sealer = new mod.StreamSealer(key);
	const parts: Uint8Array[] = [];
	try {
		let at = 0;
		while (file.size - at > SLICE) {
			const piece = new Uint8Array(await file.slice(at, at + SLICE).arrayBuffer());
			parts.push(sealer.update(piece));
			at += SLICE;
		}
		parts.push(sealer.finish(new Uint8Array(await file.slice(at).arrayBuffer())));
	} catch (e) {
		freeQuietly(sealer);
		key.fill(0);
		throw e;
	}
	const blob = new Blob(parts as BlobPart[], { type: 'application/octet-stream' });
	const digest = await sha256(new Uint8Array(await blob.arrayBuffer()));
	const text = toBase64(key);
	key.fill(0);
	return { blob, key: text, sha256: digest };
}

export type Opened =
	{ state: 'ok'; blob: Blob } | { state: 'expired' } | { state: 'tampered' } | { state: 'failed' };

// The type of the blob a received file opens to: its own only where the browser may play it.
function openType(ref: AttachmentRef): string {
	return shownAs(ref) === 'file' ? 'application/octet-stream' : ref.mime;
}

// A blob lives under its first two pairs of hex digits (`ab/cd/<hex>.bin`, sn-store `rel_path`).
// The prefix is the one GET /meta reports, the media host's own origin in production; the shell has
// asked for it by the time a message can be opened, and without it the app's own origin is tried.
export const attachmentUrl = (blob: string): string => {
	const prefix = mediaPrefix() || MEDIA_PATH;
	return `${prefix}${blob.slice(0, 2)}/${blob.slice(2, 4)}/${blob}`;
};

// Fetches, checks and opens one attachment. The order is the point: the age first (an old message
// asks for nothing), then the length and the SHA-256 of the ciphertext, then the stream.
export async function openAttachment(
	mod: StreamModule,
	ref: AttachmentRef,
	opts: { ts: number; now?: () => number; signal?: AbortSignal }
): Promise<Opened> {
	if (isExpired(opts.ts, (opts.now ?? Date.now)())) return { state: 'expired' };
	let bytes: Uint8Array;
	try {
		const res = await fetch(attachmentUrl(ref.blob), {
			credentials: 'omit',
			cache: 'no-store',
			signal: opts.signal
		});
		if (res.status === 404 || res.status === 410) return { state: 'expired' };
		if (!res.ok) return { state: 'failed' };
		bytes = new Uint8Array(await res.arrayBuffer());
	} catch {
		return { state: 'failed' };
	}
	if (bytes.length !== sealedSize(ref.size)) return { state: 'tampered' };
	if ((await sha256(bytes)) !== ref.sha256) return { state: 'tampered' };
	let key: Uint8Array;
	try {
		key = fromBase64(ref.key);
	} catch {
		return { state: 'tampered' };
	}
	if (key.length !== 32) return { state: 'tampered' };
	const opener = new mod.StreamOpener(key);
	try {
		const parts: Uint8Array[] = [];
		let at = 0;
		while (bytes.length - at > SLICE) {
			parts.push(opener.update(bytes.subarray(at, at + SLICE)));
			at += SLICE;
		}
		parts.push(opener.finish(bytes.subarray(at)));
		return { state: 'ok', blob: new Blob(parts as BlobPart[], { type: openType(ref) }) };
	} catch {
		freeQuietly(opener);
		return { state: 'tampered' };
	} finally {
		key.fill(0);
	}
}

// One object URL at a time, revoked when it is replaced and when its holder goes away.
export class ObjectUrl {
	private url: string | null = null;
	constructor(
		private readonly create: (b: Blob) => string = (b) => URL.createObjectURL(b),
		private readonly revoke: (u: string) => void = (u) => URL.revokeObjectURL(u)
	) {}
	make(blob: Blob): string {
		this.release();
		this.url = this.create(blob);
		return this.url;
	}
	release(): void {
		if (this.url !== null) this.revoke(this.url);
		this.url = null;
	}
}
