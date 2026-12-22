// Resumable upload through the routes of DESIGN 4.4.3: POST /uploads declares the size, PUT sends
// the bytes in chunks with Upload-Offset, HEAD tells how much the server holds, and POST
// .../complete hands the file over.
//
// - Chunks are 1 MiB, the offset of DESIGN 4.4.1's example error; each is a lazy slice of the
//   blob, read by fetch while it sends and dropped when the PUT answers, so no chunk stays in
//   memory and only one is in flight. fetch reports no progress inside a request, so progress
//   moves a chunk at a time, by the offset the server confirms, and never goes back.
// - Every request has its own time limit: 30 s for POST /uploads and HEAD, 60 s for a chunk and
//   for complete. A request past its limit counts as a dropped connection.
// - A 409 offset_mismatch resumes from its extra.offset. A dropped connection, a timeout or a 5xx
//   resumes from the offset HEAD reports, after a back off. MAX_RETRIES failures in a row without
//   progress end the attempt; a chunk that goes through starts the count again. A failure after
//   the upload was created carries its id, and uploadFile called again with that id resumes the
//   same upload from HEAD, so the user need not choose the file again.
// - An Upload-Offset is used only when it is a whole number within the file, and for a 204 only
//   when it lies after the chunk's start and not beyond its end; otherwise HEAD is asked. A HEAD
//   offset outside the file counts as a failed try and HEAD is asked again.
// - complete is repeated after a lost reply (the server answers a repeat with the first answer).
//   A 409 or 404 there means the state is unknown: HEAD tells whether bytes are missing (they are
//   sent, then complete again), all present (complete again) or the upload is gone.
// - A 429 on a chunk or HEAD waits its Retry-After when that is at most a minute; a longer wait, repeated
//   429s past the bound, and any 429 at create or complete, go back to the caller as busy with
//   the wait.
// - Every request is sent with cache: 'no-store', and the service worker answers only GET
//   requests and never /api/ (src/lib/sw/shell.ts), so no upload byte is cached.
// - POST /uploads is not retried: it adds the declared size to the day's quota, so a repeat after
//   a lost answer would count the file twice.
// - An upload interrupted by a reload or a closed tab is abandoned: its upload id lives only in
//   this call, and the server removes the staging file when the upload expires (DESIGN 4.6).
// - A cancel or a failure of a call that asked for it (`discardOnFailure`) discards the upload with
//   DELETE /uploads/{id} at once; the answer is not waited for and a failure of it is ignored.
import { failureFrom, ApiFailure } from '#lib/api/client.ts';
import type { MediaView, UploadPurpose } from '#lib/api/types.ts';

export const CHUNK_BYTES = 1024 * 1024;
export const MAX_RETRIES = 5;
// Time limits per request (maintainers' ruling).
export const CREATE_TIMEOUT_MS = 30_000;
export const HEAD_TIMEOUT_MS = 30_000;
export const CHUNK_TIMEOUT_MS = 60_000;
export const COMPLETE_TIMEOUT_MS = 60_000;
// The longest Retry-After a chunk waits for by itself.
const MAX_WAIT_S = 60;
// A 429 without a usable Retry-After waits this long, as the account forms do.
const DEFAULT_WAIT_S = 10;
const BASE = '/api/v1';

export type CompleteResult = { media?: MediaView; blob?: string; byte_size?: number };

export type UploadFailureKind =
	| 'quota_daily'
	| 'quota_total'
	| 'too_large'
	| 'unsupported_type'
	| 'busy'
	| 'processing'
	| 'open_uploads'
	| 'unavailable'
	| 'gone'
	| 'incomplete'
	| 'blocked'
	| 'invalid'
	| 'network'
	| 'signed_out'
	| 'refused'
	| 'server';

export type UploadStage = 'create' | 'put' | 'head' | 'complete';

export class UploadFailure extends Error {
	kind: UploadFailureKind;
	retryAfter: number | null;
	// The upload this failure belongs to, when it was created; uploadFile resumes it.
	uploadId: string | null;
	constructor(
		kind: UploadFailureKind,
		retryAfter: number | null = null,
		uploadId: string | null = null
	) {
		super(kind);
		this.name = 'UploadFailure';
		this.kind = kind;
		this.retryAfter = retryAfter;
		this.uploadId = uploadId;
	}
}

// The kind of an error answer of one upload request (DESIGN 4.4.1 and 4.4.3).
export function failureKind(stage: UploadStage, failure: unknown): UploadFailureKind {
	if (!(failure instanceof ApiFailure)) return 'server';
	if (failure.status === 0) return 'network';
	switch (failure.code) {
		case 'quota_exceeded':
			return failure.extra?.quota === 'total' ? 'quota_total' : 'quota_daily';
		case 'unauthenticated':
			return 'signed_out';
		case 'forbidden':
			return 'refused';
		case 'payload_too_large':
			return 'too_large';
		case 'unsupported_media_type':
			return 'unsupported_type';
		// 429 names its limit (the upload rate, assets still processing, or open uploads). The two
		// that count things end when those are done, not after a time, so neither names a wait.
		case 'rate_limited':
			return failure.extra?.limit === 'open_uploads'
				? 'open_uploads'
				: failure.extra?.limit === 'open_media'
					? 'processing'
					: 'busy';
		case 'not_found':
			return 'gone';
		case 'validation_failed':
			// At complete, 422 is the blocked content hash of R45; elsewhere a refused request.
			return stage === 'complete' ? 'blocked' : 'invalid';
		case 'bad_request':
			return 'invalid';
		// The server's offset and ours did not meet after every try.
		case 'offset_mismatch':
			return 'network';
		// complete found the file shorter than declared, and resending did not mend it.
		case 'conflict':
			return 'incomplete';
		case 'unavailable':
			return 'unavailable';
		default:
			return 'server';
	}
}

// Exponential back off from 0.5 s doubling to 8 s, with jitter between half and all of it, so
// many clients cut off together do not come back together.
export function backoffMs(attempt: number, random: () => number = Math.random): number {
	const ceiling = Math.min(8000, 500 * 2 ** attempt);
	return Math.round(ceiling * (0.5 + 0.5 * random()));
}

// Waits ms, or rejects with the signal's reason as soon as it aborts.
export function sleep(ms: number, signal?: AbortSignal): Promise<void> {
	return new Promise((resolve, reject) => {
		if (signal?.aborted) return reject(signal.reason);
		const onAbort = () => {
			clearTimeout(timer);
			reject(signal?.reason);
		};
		const timer = setTimeout(() => {
			signal?.removeEventListener('abort', onAbort);
			resolve();
		}, ms);
		signal?.addEventListener('abort', onAbort, { once: true });
	});
}

const NETWORK = Symbol('network');

// One request with its time limit. A refused connection or a request past its limit gives
// NETWORK; an abort by the caller stays the caller's AbortError.
async function send(
	method: string,
	path: string,
	signal: AbortSignal | undefined,
	limitMs: number,
	headers: Record<string, string> = {},
	body?: BodyInit
): Promise<Response | typeof NETWORK> {
	signal?.throwIfAborted();
	const limit = new AbortController();
	const timer = setTimeout(
		() => limit.abort(new DOMException('the request took too long', 'TimeoutError')),
		limitMs
	);
	try {
		return await fetch(BASE + path, {
			method,
			headers: { Accept: 'application/json', ...headers },
			body,
			credentials: 'same-origin',
			cache: 'no-store',
			signal: signal ? AbortSignal.any([signal, limit.signal]) : limit.signal
		});
	} catch (e) {
		if (signal?.aborted) throw signal.reason;
		if (e instanceof Error && e.name === 'AbortError' && !limit.signal.aborted) throw e;
		return NETWORK;
	} finally {
		clearTimeout(timer);
	}
}

// An offset the server sent, when it is a whole number within [low, high].
function offsetWithin(value: unknown, low: number, high: number): number | null {
	const n = typeof value === 'string' && value.trim() !== '' ? Number(value) : value;
	return typeof n === 'number' && Number.isInteger(n) && n >= low && n <= high ? n : null;
}

type UploadOptions = {
	signal?: AbortSignal;
	uploadId?: string;
	// Discard the upload on the server (DELETE /uploads/{id}) when this call ends in a failure or a
	// cancel after it was created, so its part and its declared bytes are freed at once and not
	// after 24 hours. Left off by a caller that resumes a failed upload by its id.
	discardOnFailure?: boolean;
	// Told the id of the upload once it exists.
	onCreated?: (id: string) => void;
};

// Asks the server to discard an upload of ours: best effort, never throws and never waits for the
// caller, since the failure or the cancel it follows is what the person is told about. An answer
// of 404 (already gone, or already named by a message) and a lost request both leave the server's
// own 24 hour expiry to collect it.
export async function discardUpload(id: string): Promise<void> {
	try {
		await send('DELETE', `/uploads/${encodeURIComponent(id)}`, undefined, HEAD_TIMEOUT_MS);
	} catch {
		// Nothing to do: the expiry collects it.
	}
}

export async function uploadFile(
	blob: Blob,
	purpose: UploadPurpose,
	onProgress: (sent: number, total: number) => void,
	opts: UploadOptions = {}
): Promise<CompleteResult> {
	let made = opts.uploadId ?? null;
	try {
		return await runUpload(blob, purpose, onProgress, {
			...opts,
			onCreated: (id) => {
				made = id;
				opts.onCreated?.(id);
			}
		});
	} catch (e) {
		const id = e instanceof UploadFailure && e.uploadId !== null ? e.uploadId : made;
		if (opts.discardOnFailure && id !== null) void discardUpload(id);
		throw e;
	}
}

async function runUpload(
	blob: Blob,
	purpose: UploadPurpose,
	onProgress: (sent: number, total: number) => void,
	opts: UploadOptions
): Promise<CompleteResult> {
	const { signal } = opts;
	signal?.throwIfAborted();
	const total = blob.size;
	let reported = -1;
	const report = (sent: number) => {
		if (sent <= reported) return;
		reported = sent;
		onProgress(sent, total);
	};

	let uploadId = opts.uploadId ?? null;
	if (uploadId === null) {
		const created = await send(
			'POST',
			'/uploads',
			signal,
			CREATE_TIMEOUT_MS,
			{ 'Content-Type': 'application/json' },
			JSON.stringify({
				purpose,
				byte_size: total,
				content_type: blob.type || 'application/octet-stream'
			})
		);
		// Not retried: POST /uploads adds the declared size to the day's quota.
		if (created === NETWORK) throw new UploadFailure('network');
		if (!created.ok) {
			const f = await failureFrom(created);
			throw new UploadFailure(failureKind('create', f), f.retryAfter);
		}
		const answer = (await created.json()) as { upload_id: string; max_bytes: number };
		if (typeof answer.upload_id !== 'string') throw new UploadFailure('server');
		if (typeof answer.max_bytes === 'number' && total > answer.max_bytes)
			throw new UploadFailure('too_large');
		uploadId = answer.upload_id;
		opts.onCreated?.(uploadId);
	}
	const id = uploadId;
	const path = `/uploads/${encodeURIComponent(id)}`;
	const fail = (kind: UploadFailureKind, retryAfter: number | null = null) =>
		new UploadFailure(kind, retryAfter, id);
	const refusal = async (stage: UploadStage, response: Response) => {
		const f = await failureFrom(response);
		return fail(failureKind(stage, f), f.retryAfter);
	};
	report(0);

	let failures = 0;
	let busyWait: number | null = null;
	// Counts a failed try, ends the attempt past the bound, and waits before the next one. A run of
	// 429s ends as busy with its wait, anything else as a network failure.
	const failed = async (waitMs?: number, busy: number | null = null) => {
		failures++;
		busyWait = busy;
		if (failures > MAX_RETRIES) throw busyWait !== null ? fail('busy', busyWait) : fail('network');
		await sleep(waitMs ?? backoffMs(failures - 1), signal);
	};
	// A 429 on a chunk or HEAD waits its Retry-After when that is at most a minute and counts as a
	// failed try; a longer wait ends the attempt as busy.
	const tooMany = async (failure: { retryAfter: number | null }) => {
		const wait =
			failure.retryAfter !== null && failure.retryAfter > 0 ? failure.retryAfter : DEFAULT_WAIT_S;
		if (wait > MAX_WAIT_S) throw fail('busy', wait);
		await failed(wait * 1000, wait);
	};
	// Asks HEAD how much the server holds. Null when the try failed and was counted (a lost
	// connection, a 5xx, a 429, or an offset outside the file, which the server should never send),
	// so the caller asks again; a 404 or other refusal is returned for the caller to word.
	const askHead = async (): Promise<number | Response | null> => {
		const head = await send('HEAD', path, signal, HEAD_TIMEOUT_MS);
		if (head === NETWORK || head.status >= 500) {
			await failed();
			return null;
		}
		if (head.status === 429) {
			await tooMany(await failureFrom(head));
			return null;
		}
		if (!head.ok) return head;
		const at = offsetWithin(head.headers.get('Upload-Offset'), 0, total);
		if (at === null) await failed();
		return at;
	};

	let offset = 0;
	let confirmed = 0;
	let needHead = opts.uploadId !== undefined;
	while (true) {
		// The chunks.
		while (true) {
			signal?.throwIfAborted();
			if (needHead) {
				const at = await askHead();
				if (at === null) continue;
				if (at instanceof Response) throw await refusal('head', at);
				offset = at;
				report(at);
				needHead = false;
			}
			if (offset >= total) break;

			const end = Math.min(total, offset + CHUNK_BYTES);
			const put = await send(
				'PUT',
				path,
				signal,
				CHUNK_TIMEOUT_MS,
				{ 'Upload-Offset': String(offset), 'Content-Type': 'application/octet-stream' },
				blob.slice(offset, end)
			);
			if (put === NETWORK || put.status >= 500) {
				await failed();
				needHead = true;
				continue;
			}
			if (put.status === 204) {
				const header = put.headers.get('Upload-Offset');
				const at = header === null ? end : offsetWithin(header, offset + 1, end);
				if (at === null) {
					await failed();
					needHead = true;
					continue;
				}
				offset = at;
				if (at > confirmed) {
					confirmed = at;
					failures = 0;
				}
				report(at);
				continue;
			}
			const failure = await failureFrom(put);
			if (failure.code === 'offset_mismatch') {
				failures++;
				if (failures > MAX_RETRIES) throw fail('network');
				const at = offsetWithin(failure.extra?.offset, 0, total);
				if (at === null) needHead = true;
				else offset = at;
				continue;
			}
			if (failure.status === 429) {
				await tooMany(failure);
				continue;
			}
			throw fail(failureKind('put', failure), failure.retryAfter);
		}

		// complete, repeated after a lost reply; a 409 or 404 is checked with HEAD before any word.
		let more = false;
		while (!more) {
			const done = await send(
				'POST',
				`${path}/complete`,
				signal,
				COMPLETE_TIMEOUT_MS,
				{ 'Content-Type': 'application/json' },
				'{}'
			);
			if (done === NETWORK || done.status >= 500) {
				await failed();
				continue;
			}
			if (done.ok) return (await done.json()) as CompleteResult;
			const failure = await failureFrom(done);
			if (failure.code !== 'conflict' && failure.code !== 'not_found')
				throw fail(failureKind('complete', failure), failure.retryAfter);
			const at = await askHead();
			if (at === null) continue;
			if (at instanceof Response) throw fail(failure.code === 'conflict' ? 'incomplete' : 'gone');
			await failed();
			if (at < total) {
				offset = at;
				more = true;
			}
		}
	}
}
