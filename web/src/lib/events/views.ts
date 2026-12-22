// View reports for POST /events/views (DESIGN 4.4.3 and 4.8.2, DECISIONS Revision 27).
//
// Reports wait in memory and go out in one request of at most 100 items: at once when 100 wait,
// else 10 s after the first of the batch was made, and at once, with keepalive, when the page is
// hidden, since a phone may never show it again. A report the server cannot take is kept out
// before it is queued, because one bad item makes the server refuse the whole batch: it needs a
// feed page's request id (32 hex digits) and a post id, and its numbers are sent as whole numbers
// the columns hold, never negative. One report goes out per request id and post: the server
// counts a post once per request id and ignores a repeat (DESIGN 4.8.2).
//
// Answers. 204 is done. A 422 or any other refusal drops the batch: the same items would be
// refused again. A 429 keeps the batch and sends nothing before its Retry-After (10 s without
// one). No answer or a 5xx keeps the batch and tries again 10 s later. At most 1,000 reports are
// held; past that the oldest are dropped.

import { failureFrom } from '#lib/api/client.ts';

export type ViewReport = {
	request_id: string;
	post_id: string;
	position: number;
	dwell_ms: number;
	watch_ms: number | null;
	video_duration_ms: number | null;
	completed: boolean;
};

const MAX_BATCH = 100;
const BATCH_MS = 10_000;
const MAX_HELD = 1_000;
const MAX_MADE = 10_000;
const REQUEST_ID = /^[0-9a-fA-F]{32}$/;
const ID = /^[0-9]{1,20}$/;
// The columns: position is a smallint, the times are integers.
const MAX_POSITION = 32_767;
const MAX_MS = 2_147_483_647;

let queue: ViewReport[] = [];
// Request id and post of every report made, so a repeat is not sent.
const made = new Set<string>();
let timer: ReturnType<typeof setTimeout> | undefined;
let sending = false;
let blockedUntil = 0;
let listening = false;

const whole = (n: number, max: number) =>
	Number.isFinite(n) ? Math.min(Math.max(Math.round(n), 0), max) : 0;
const wholeOrNull = (n: number | null) =>
	n === null || !Number.isFinite(n) ? null : whole(n, MAX_MS);

// Queues the report of one stay on a post of a feed page. Never throws and never waits.
export function reportView(v: ViewReport): void {
	if (!REQUEST_ID.test(v.request_id) || !ID.test(v.post_id)) return;
	const key = `${v.request_id}:${v.post_id}`;
	if (made.has(key)) return;
	// A request id is good for an hour, so a long session can forget the oldest.
	if (made.size >= MAX_MADE) made.clear();
	made.add(key);
	queue.push({
		request_id: v.request_id,
		post_id: v.post_id,
		position: whole(v.position, MAX_POSITION),
		dwell_ms: whole(v.dwell_ms, MAX_MS),
		watch_ms: wholeOrNull(v.watch_ms),
		video_duration_ms: wholeOrNull(v.video_duration_ms),
		completed: v.completed === true
	});
	if (queue.length > MAX_HELD) queue = queue.slice(-MAX_HELD);
	listen();
	if (queue.length >= MAX_BATCH) flushViews();
	else schedule(BATCH_MS);
}

function schedule(ms: number): void {
	if (timer !== undefined) return;
	timer = setTimeout(() => {
		timer = undefined;
		flushViews();
	}, ms);
}

// Sends the oldest reports now. With `keepalive` (the page is being hidden) it sends even while
// another batch is on its way, and the browser finishes the request if the page goes away.
export function flushViews(keepalive = false): void {
	if (queue.length === 0 || (sending && !keepalive)) return;
	const wait = blockedUntil - Date.now();
	if (wait > 0) {
		schedule(wait);
		return;
	}
	clearTimeout(timer);
	timer = undefined;
	const batch = queue.splice(0, MAX_BATCH);
	sending = true;
	void send(batch, keepalive).then((retryIn) => {
		sending = false;
		if (retryIn !== null) {
			queue = [...batch, ...queue].slice(-MAX_HELD);
			blockedUntil = Date.now() + retryIn;
		}
		if (queue.length >= MAX_BATCH && retryIn === null) flushViews();
		else if (queue.length > 0) schedule(retryIn ?? BATCH_MS);
	});
}

// Null when the batch is done with (sent or refused), else how long to wait before sending it
// again.
async function send(items: ViewReport[], keepalive: boolean): Promise<number | null> {
	let response: Response;
	try {
		response = await fetch('/api/v1/events/views', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
			credentials: 'same-origin',
			body: JSON.stringify({ items }),
			keepalive
		});
	} catch {
		return BATCH_MS;
	}
	if (response.ok) return null;
	if (response.status === 429) {
		const failure = await failureFrom(response);
		return (failure.retryAfter || BATCH_MS / 1000) * 1000;
	}
	return response.status >= 500 ? BATCH_MS : null;
}

// Hiding the page sends what waits: on a phone a hidden page may be closed without warning.
function listen(): void {
	if (listening || typeof document === 'undefined') return;
	listening = true;
	document.addEventListener('visibilitychange', () => {
		if (document.visibilityState === 'hidden') flushViews(true);
	});
}
