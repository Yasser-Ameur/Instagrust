// An in-memory stand in for the upload routes of DESIGN 4.4.3, installed as the global fetch by
// the upload tests. It checks offsets as snd does, answers a repeated complete with the first
// answer (DESIGN 4.4.3), and can be told to misbehave on chosen requests.
import type { MediaView } from '#lib/api/types.ts';

type Status = {
	answer: 'status';
	status: number;
	code: string;
	retryAfter?: string;
	extra?: Record<string, unknown>;
};

export type Injection =
	// The PUT whose Upload-Offset equals `at` (the first time) gets this answer instead.
	| { on: 'put'; at: number; answer: 'offset_mismatch'; offset: number }
	| { on: 'put'; at: number; answer: 'network'; keep?: number }
	| { on: 'put'; at: number; answer: 'stall' }
	// The chunk is stored but the 204 carries this Upload-Offset value.
	| { on: 'put'; at: number; answer: 'bad_offset'; header: string }
	| ({ on: 'put'; at: number } & Status)
	| { on: 'head' | 'create' | 'complete'; answer: 'network' | 'stall' }
	// HEAD answers 204 with this Upload-Offset value.
	| { on: 'head'; answer: 'bad_offset'; header: string }
	// complete is done by the server, then the reply is lost.
	| { on: 'complete'; answer: 'lost' }
	| ({ on: 'create' | 'complete' | 'head' } & Status);

export type Request = { method: string; path: string; offset: number | null; bodyBytes: number };

export function fakeUploads(opts: { injections?: Injection[]; media?: Partial<MediaView> } = {}) {
	const injections = [...(opts.injections ?? [])];
	const requests: Request[] = [];
	let received: Uint8Array<ArrayBuffer> = new Uint8Array(0);
	let declared = 0;
	let completed = false;
	let discarded = false;
	// Make the discard fail as a lost connection does.
	let discardFails = false;
	let inFlight = 0;
	let maxInFlight = 0;
	const bodies: unknown[] = [];

	function take(on: string, at: number | null): Injection | undefined {
		const i = injections.findIndex(
			(j) => j.on === on && (j.on !== 'put' || ('at' in j && j.at === at))
		);
		return i < 0 ? undefined : injections.splice(i, 1)[0];
	}

	function error(
		status: number,
		code: string,
		headers: Record<string, string> = {},
		extra?: object
	) {
		return new Response(
			JSON.stringify({ error: { code, message: code, ...(extra ? { extra } : {}) } }),
			{ status, headers: { 'Content-Type': 'application/json', ...headers } }
		);
	}

	function status(j: Status) {
		return error(j.status, j.code, j.retryAfter ? { 'Retry-After': j.retryAfter } : {}, j.extra);
	}

	// A request that never answers until its signal aborts, as a stalled connection.
	function stall(signal: AbortSignal | null | undefined): Promise<Response> {
		return new Promise((_, reject) => {
			signal?.addEventListener('abort', () => reject(signal.reason), { once: true });
		});
	}

	const media: MediaView = {
		id: '42',
		kind: 'image',
		state: 'uploaded',
		failure: null,
		width: null,
		height: null,
		duration_ms: null,
		thumbhash: null,
		renditions: [],
		poster: null,
		hls: null,
		...opts.media
	};

	async function handle(url: string, init: RequestInit): Promise<Response> {
		const method = init.method ?? 'GET';
		const path = url.replace(/^\/api\/v1/, '');
		const headers = new Headers(init.headers);
		const offsetHeader = headers.get('Upload-Offset');
		const offset = offsetHeader === null ? null : Number(offsetHeader);
		let bodyBytes = 0;
		if (init.body instanceof Blob) bodyBytes = init.body.size;
		requests.push({ method, path, offset, bodyBytes });
		init.signal?.throwIfAborted();

		if (method === 'POST' && path === '/uploads') {
			const j = take('create', null);
			if (j?.answer === 'network') throw new TypeError('Failed to fetch');
			if (j?.answer === 'stall') return stall(init.signal);
			if (j?.answer === 'status') return status(j);
			const body = JSON.parse(String(init.body));
			declared = body.byte_size;
			return new Response(JSON.stringify({ upload_id: '7', max_bytes: declared }), {
				status: 201,
				headers: { 'Content-Type': 'application/json' }
			});
		}
		if (method === 'DELETE' && path === '/uploads/7') {
			if (discardFails) throw new TypeError('Failed to fetch');
			if (discarded) return error(404, 'not_found');
			discarded = true;
			return new Response(null, { status: 204 });
		}
		if (method === 'PUT' && path === '/uploads/7') {
			if (completed || discarded) return error(404, 'not_found');
			bodies.push(init.body);
			const j = take('put', offset);
			if (j?.answer === 'network') {
				// The connection drops after the server stored `keep` bytes of this chunk.
				const keep = ('keep' in j ? j.keep : 0) ?? 0;
				if (keep > 0 && init.body instanceof Blob) {
					const part = new Uint8Array(await init.body.slice(0, keep).arrayBuffer());
					received = concat(received, part);
				}
				throw new TypeError('Failed to fetch');
			}
			if (j?.answer === 'stall') return stall(init.signal);
			if (j?.answer === 'offset_mismatch') {
				// A valid offset trims what the server keeps to that size, as after a tail it never
				// stored; an invalid one is a lie the client must not use.
				if (Number.isInteger(j.offset) && j.offset >= 0 && j.offset <= received.length)
					received = received.slice(0, j.offset);
				return error(
					409,
					'offset_mismatch',
					{ 'Upload-Offset': String(j.offset) },
					{ offset: j.offset }
				);
			}
			if (j?.answer === 'status') return status(j);
			if (offset !== received.length)
				return error(
					409,
					'offset_mismatch',
					{ 'Upload-Offset': String(received.length) },
					{ offset: received.length }
				);
			const part = new Uint8Array(await (init.body as Blob).arrayBuffer());
			if (received.length + part.length > declared) return error(413, 'payload_too_large');
			received = concat(received, part);
			const header = j?.answer === 'bad_offset' ? j.header : String(received.length);
			return new Response(null, { status: 204, headers: { 'Upload-Offset': header } });
		}
		if (method === 'HEAD' && path === '/uploads/7') {
			if (completed) return error(404, 'not_found');
			const j = take('head', null);
			if (j?.answer === 'network') throw new TypeError('Failed to fetch');
			if (j?.answer === 'stall') return stall(init.signal);
			if (j?.answer === 'status') return status(j);
			const header = j?.answer === 'bad_offset' ? j.header : String(received.length);
			return new Response(null, { status: 204, headers: { 'Upload-Offset': header } });
		}
		if (method === 'POST' && path === '/uploads/7/complete') {
			const j = take('complete', null);
			if (j?.answer === 'network') throw new TypeError('Failed to fetch');
			if (j?.answer === 'stall') return stall(init.signal);
			if (j?.answer === 'status') return status(j);
			if (!completed && received.length !== declared) return error(409, 'conflict');
			completed = true;
			if (j?.answer === 'lost') throw new TypeError('Failed to fetch');
			return new Response(JSON.stringify({ media }), {
				status: 202,
				headers: { 'Content-Type': 'application/json' }
			});
		}
		return error(404, 'not_found');
	}

	const fetch = async (url: string, init: RequestInit = {}) => {
		inFlight++;
		maxInFlight = Math.max(maxInFlight, inFlight);
		try {
			return await handle(url, init);
		} finally {
			inFlight--;
		}
	};

	return {
		fetch,
		requests,
		bodies,
		received: () => received,
		// Drops the tail the server holds, as if bytes it acknowledged were lost.
		truncate: (n: number) => (received = received.slice(0, n)),
		maxInFlight: () => maxInFlight,
		discarded: () => discarded,
		failDiscards: () => (discardFails = true)
	};
}

function concat(a: Uint8Array, b: Uint8Array): Uint8Array<ArrayBuffer> {
	const out = new Uint8Array(a.length + b.length);
	out.set(a);
	out.set(b, a.length);
	return out;
}

// A blob of n bytes whose content is its own byte positions modulo 251, so a reordered or
// duplicated chunk shows in the received bytes.
export function patterned(n: number, type = 'image/jpeg'): Blob {
	const bytes = new Uint8Array(n);
	for (let i = 0; i < n; i++) bytes[i] = i % 251;
	return new Blob([bytes], { type });
}

export async function bytesOf(blob: Blob): Promise<Uint8Array> {
	return new Uint8Array(await blob.arrayBuffer());
}
