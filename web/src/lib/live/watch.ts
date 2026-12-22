// The page's one counter stream. Each card on screen asks for its post's counts; one stream
// carries every post asked for (the 50 asked for last), since a session may hold only 3 streams
// (DESIGN 4.5.2). The asks settle for 1.5 s before the stream changes, so a scroll does not open
// a stream per card. A post leaving keeps the stream as it is; a post the stream lacks opens a new
// one with the current posts, as the server wants a reconnect with the current ids. The stream is
// closed while the page is hidden and opened again when it shows.

import { watchCounts, type Counts } from './counters.ts';

const SETTLE_MS = 1_500;
const MAX_IDS = 50;

const listeners = new Map<string, Set<(c: Counts) => void>>();
let current: { ids: Set<string>; stop: () => void } | null = null;
let timer: ReturnType<typeof setTimeout> | undefined;
let listening = false;

// Calls onCounts with each counts event of the post until the function it returns is called.
export function followCounts(postId: string, onCounts: (c: Counts) => void): () => void {
	let set = listeners.get(postId);
	if (!set) listeners.set(postId, (set = new Set()));
	set.add(onCounts);
	listen();
	settle();
	return () => {
		set.delete(onCounts);
		if (set.size === 0 && listeners.get(postId) === set) listeners.delete(postId);
		settle();
	};
}

function settle(): void {
	clearTimeout(timer);
	timer = setTimeout(update, SETTLE_MS);
}

function update(): void {
	clearTimeout(timer);
	const ids = [...listeners.keys()].slice(-MAX_IDS);
	if (document.visibilityState === 'hidden' || ids.length === 0) {
		current?.stop();
		current = null;
		return;
	}
	if (current && ids.every((id) => current?.ids.has(id))) return;
	current?.stop();
	const stop = watchCounts(ids, (c) => {
		for (const fn of listeners.get(c.post_id) ?? []) fn(c);
	});
	current = { ids: new Set(ids), stop };
}

function listen(): void {
	if (listening) return;
	listening = true;
	document.addEventListener('visibilitychange', update);
}
