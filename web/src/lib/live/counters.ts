// Live like and comment counts over GET /stream/counters (DESIGN 4.5.2, DECISIONS Revision 28).
//
// The stream is read with fetch rather than EventSource, because an EventSource cannot see the
// status of a refusal: a session's fourth stream answers 429 with Retry-After, which must be
// waited for, and a 422 or 401 must stop the reconnects, which EventSource never tells apart from
// a network failure.
//
// Reconnects. The server ends every stream after 10 minutes and at its drain, and the client then
// reconnects with its current ids. A stream that lived at least 30 s is followed by a new one
// after 1 s. A failure (no answer, a 5xx, a stream that ended sooner, or one silent for 45 s,
// which is past two keepalives of 20 s) waits 1 s, then 2, 4, 8, 16 and at most 30 s; a 429
// waits its Retry-After, or 30 s without one. Each wait is cut by up to half at random, so
// clients cut off together by a restart do not come back together. A 400, 401, 403, 404 or 422
// stops for good: asking again cannot succeed.

import { failureFrom } from '#lib/api/client.ts';

export type Counts = { post_id: string; likes: number; comments: number };

// At most 50 distinct ids per stream (DESIGN 4.4.3).
const MAX_IDS = 50;
const ID = /^[0-9]{1,20}$/;
const LIVED_MS = 30_000;
const SILENCE_MS = 45_000;
const FIRST_WAIT_MS = 1_000;
const MAX_WAIT_MS = 30_000;
const LIMITED_WAIT_S = 30;
const FINAL = new Set([400, 401, 403, 404, 422]);

function isCounts(v: unknown): v is Counts {
	if (typeof v !== 'object' || v === null) return false;
	const c = v as Record<string, unknown>;
	return (
		typeof c.post_id === 'string' &&
		Number.isSafeInteger(c.likes) &&
		Number.isSafeInteger(c.comments)
	);
}

// Calls onCounts with every counts event of the posts in postIds, reconnecting as above, until
// the function it returns is called. Ids that are not decimal ids are left out; with none left
// nothing is opened.
export function watchCounts(postIds: string[], onCounts: (c: Counts) => void): () => void {
	const ids = [...new Set(postIds.filter((id) => ID.test(id)))].slice(0, MAX_IDS);
	if (ids.length === 0) return () => {};
	const url = `/api/v1/stream/counters?post_ids=${ids.join(',')}`;
	let stopped = false;
	let failures = 0;
	let abort: AbortController | null = null;
	let wait: ReturnType<typeof setTimeout> | undefined;

	const later = (ms: number) => {
		if (!stopped) wait = setTimeout(open, ms * (0.5 + 0.5 * Math.random()));
	};
	const fail = () => later(Math.min(FIRST_WAIT_MS * 2 ** failures++, MAX_WAIT_MS));

	async function open(): Promise<void> {
		const controller = new AbortController();
		abort = controller;
		let silence: ReturnType<typeof setTimeout> | undefined;
		const heard = () => {
			clearTimeout(silence);
			silence = setTimeout(() => controller.abort(), SILENCE_MS);
		};
		const opened = Date.now();
		try {
			heard();
			const response = await fetch(url, {
				headers: { Accept: 'text/event-stream' },
				credentials: 'same-origin',
				cache: 'no-store',
				signal: controller.signal
			});
			if (!response.ok || !response.body) {
				clearTimeout(silence);
				if (stopped) return;
				if (FINAL.has(response.status)) return;
				if (response.status === 429) {
					const failure = await failureFrom(response);
					return later((failure.retryAfter || LIMITED_WAIT_S) * 1000);
				}
				return fail();
			}
			await read(response.body, controller, heard);
			clearTimeout(silence);
			if (stopped) return;
			if (controller.signal.aborted) return fail();
			if (Date.now() - opened >= LIVED_MS) {
				failures = 0;
				return later(FIRST_WAIT_MS);
			}
			fail();
		} catch {
			clearTimeout(silence);
			if (!stopped) fail();
		}
	}

	// Reads events until the body ends; each chunk read counts as heard.
	async function read(
		body: ReadableStream<Uint8Array>,
		controller: AbortController,
		heard: () => void
	): Promise<void> {
		const reader = body.getReader();
		controller.signal.addEventListener('abort', () => void reader.cancel().catch(() => {}));
		const decoder = new TextDecoder();
		let buffer = '';
		let name = '';
		let data = '';
		for (;;) {
			const { done, value } = await reader.read();
			if (done || stopped) return;
			heard();
			buffer += decoder.decode(value, { stream: true });
			const lines = buffer.split(/\r?\n/);
			buffer = lines.pop() ?? '';
			for (const line of lines) {
				if (line === '') {
					if (name === 'counts') deliver(data);
					name = '';
					data = '';
				} else if (line.startsWith('event:')) name = line.slice(6).trim();
				else if (line.startsWith('data:')) data += line.slice(5).trim();
			}
		}
	}

	function deliver(data: string): void {
		let parsed: unknown;
		try {
			parsed = JSON.parse(data);
		} catch {
			return;
		}
		if (!stopped && isCounts(parsed)) onCounts(parsed);
	}

	void open();
	return () => {
		stopped = true;
		clearTimeout(wait);
		abort?.abort();
	};
}
