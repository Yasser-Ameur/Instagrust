// The status page of a notice (DESIGN 4.4.3: GET /notices/{id} with its token). The token travels in the
// address's fragment, which a browser never sends anywhere, and this module reads it once from
// the string it is given. The server reads the token from the query of this one request and
// answers 404 alike for an unknown notice, a missing token and a wrong one; so does this module,
// with one sentence. The token is kept nowhere: no storage, no history entry, no log, no page
// text. (A browser's own network log of the request can still show its address.)

import { ApiFailure, api } from '#lib/api/client.ts';
import { safetyMessage } from './messages.ts';
import { STATUS_TEXT } from './sentences.ts';

// An id is a decimal string of a 64 bit integer (DESIGN 4.4.1).
const ID = /^[0-9]{1,20}$/;
const FRAGMENT = /^#([A-Za-z0-9_-]{43})$/;

// The token of a fragment (location.hash), or null when it is not 43 characters of base64url.
export function tokenFromHash(hash: string): string | null {
	return FRAGMENT.exec(hash)?.[1] ?? null;
}

// The one place a token joins a request path, as the server reads it.
export function noticeStatusPath(id: string, token: string): string {
	return `/notices/${id}?token=${token}`;
}

export type StatusState = 'open' | 'actioned' | 'dismissed';

export type StatusView =
	| {
			kind: 'status';
			state: StatusState;
			words: string;
			received_at: string;
			decided_at: string | null;
			decision: string | null;
	  }
	| { kind: 'not_found'; words: string }
	| { kind: 'failed'; words: string };

const NOT_FOUND: StatusView = { kind: 'not_found', words: STATUS_TEXT.notFound };

function isState(value: unknown): value is StatusState {
	return value === 'open' || value === 'actioned' || value === 'dismissed';
}

function readStatus(body: unknown): StatusView | null {
	if (typeof body !== 'object' || body === null) return null;
	const b = body as Record<string, unknown>;
	if (!isState(b.state) || typeof b.received_at !== 'string') return null;
	const decidedAt = b.decided_at ?? null;
	const decision = b.decision ?? null;
	if (decidedAt !== null && typeof decidedAt !== 'string') return null;
	if (decision !== null && typeof decision !== 'string') return null;
	return {
		kind: 'status',
		state: b.state,
		words: STATUS_TEXT[b.state],
		received_at: b.received_at,
		decided_at: decidedAt,
		decision
	};
}

export async function loadNoticeStatus(
	id: string,
	hash: string,
	signal?: AbortSignal
): Promise<StatusView> {
	const token = tokenFromHash(hash);
	if (token === null || !ID.test(id)) return NOT_FOUND;
	try {
		const view = readStatus(
			await api<unknown>('GET', noticeStatusPath(id, token), undefined, { signal })
		);
		return (
			view ?? { kind: 'failed', words: safetyMessage({}, new ApiFailure('internal', 200, '')) }
		);
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 404) return NOT_FOUND;
		if (e instanceof Error && e.name === 'AbortError') throw e;
		return { kind: 'failed', words: safetyMessage({}, e) };
	}
}
