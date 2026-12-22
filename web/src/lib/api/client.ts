// The one way the web app calls snd. Requests go to /api/v1 on the page's own origin, so the
// sid cookie rides along and the Origin header matches http.public_origin (DESIGN 4.4.1).

const BASE = '/api/v1';

// The error code a status means when the body is not the error shape, for example a 502 page
// from the proxy. Codes follow the table of DESIGN 4.4.1.
const CODE_BY_STATUS: Record<number, string> = {
	400: 'bad_request',
	401: 'unauthenticated',
	403: 'forbidden',
	404: 'not_found',
	409: 'conflict',
	410: 'gone',
	413: 'payload_too_large',
	415: 'unsupported_media_type',
	422: 'validation_failed',
	429: 'rate_limited',
	502: 'unavailable',
	503: 'unavailable',
	504: 'unavailable'
};

export class ApiFailure extends Error {
	code: string;
	status: number;
	retryAfter: number | null;
	extra: Record<string, unknown> | null;

	constructor(
		code: string,
		status: number,
		message: string,
		retryAfter: number | null = null,
		extra: Record<string, unknown> | null = null
	) {
		super(message);
		this.name = 'ApiFailure';
		this.code = code;
		this.status = status;
		this.retryAfter = retryAfter;
		this.extra = extra;
	}
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

// The longest wait a Retry-After may ask for; a longer one is read as this.
const MAX_RETRY_AFTER_S = 86_400;

// Retry-After as whole seconds, or as an HTTP date read as the seconds from now, clamped to at
// most a day. A negative value, a date already past and anything unreadable give null, so every
// caller falls back to its own default wait.
function retryAfterSeconds(value: string | null): number | null {
	if (value === null) return null;
	let seconds = /^\s*-?\d+\s*$/.test(value) ? Number.parseInt(value, 10) : NaN;
	if (Number.isNaN(seconds)) {
		const at = Date.parse(value);
		if (Number.isNaN(at)) return null;
		seconds = Math.ceil((at - Date.now()) / 1000);
	}
	return seconds < 0 ? null : Math.min(seconds, MAX_RETRY_AFTER_S);
}

// Called when any answer is 401 unauthenticated (set by the session store, which owns what the
// app does about it).
let whenUnauthenticated: (() => void) | null = null;

export function onUnauthenticated(handler: (() => void) | null): void {
	whenUnauthenticated = handler;
}

// Reads a failed response as an ApiFailure. Exported for callers that use fetch directly, such
// as the upload PUT, which sends raw bytes and reads the Upload-Offset header itself.
export async function failureFrom(response: Response): Promise<ApiFailure> {
	const failure = await readFailure(response);
	// The session behind the cookie is gone: whoever holds the signed in view is told, once.
	if (failure.status === 401 && failure.code === 'unauthenticated') whenUnauthenticated?.();
	return failure;
}

async function readFailure(response: Response): Promise<ApiFailure> {
	const retryAfter = retryAfterSeconds(response.headers.get('Retry-After'));
	let body: unknown = null;
	try {
		body = await response.json();
	} catch {
		// Not JSON: the code then comes from the status.
	}
	const error = isRecord(body) ? body.error : null;
	if (isRecord(error) && typeof error.code === 'string') {
		const message = typeof error.message === 'string' ? error.message : error.code;
		const extra = isRecord(error.extra) ? error.extra : null;
		return new ApiFailure(error.code, response.status, message, retryAfter, extra);
	}
	const code = CODE_BY_STATUS[response.status] ?? 'internal';
	return new ApiFailure(code, response.status, `HTTP ${response.status}`, retryAfter);
}

export async function api<T>(
	method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE' | 'HEAD',
	path: string,
	body?: unknown,
	// `headers` is given the headers of a successful answer (the stories viewer reads its Date).
	opts?: { signal?: AbortSignal; headers?: (headers: Headers) => void }
): Promise<T> {
	if (!path.startsWith('/')) throw new TypeError(`api path must start with "/": ${path}`);
	const headers: Record<string, string> = { Accept: 'application/json' };
	const init: RequestInit = { method, headers, credentials: 'same-origin', signal: opts?.signal };
	if (body !== undefined) {
		headers['Content-Type'] = 'application/json';
		init.body = JSON.stringify(body);
	}

	let response: Response;
	try {
		response = await fetch(BASE + path, init);
	} catch (e) {
		// An abort the caller asked for stays an AbortError, so it can be told apart from an outage.
		if (e instanceof Error && e.name === 'AbortError') throw e;
		const reason = e instanceof Error ? e.message : String(e);
		throw new ApiFailure('unavailable', 0, `the server could not be reached: ${reason}`);
	}

	if (!response.ok) throw await failureFrom(response);
	opts?.headers?.(response.headers);
	if (method === 'HEAD' || response.status === 204) return undefined as T;
	const text = await response.text();
	if (text === '') return undefined as T;
	try {
		return JSON.parse(text) as T;
	} catch {
		throw new ApiFailure(
			'internal',
			response.status,
			'the server answered with a body that is not JSON'
		);
	}
}
