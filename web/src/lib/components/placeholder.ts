// Decoded ThumbHash placeholders, shared by every image on the page.
//
// Decoding a hash takes about a millisecond, which a page of posts with avatars turns into a long
// task if it happens during render. So a decoded hash is kept in a cache bounded at MAX_CACHED
// entries (the least recently used goes first), and a hash not decoded yet is queued and decoded
// in idle time, a few at a time within the time the browser offers, never during a render.
//
// A placeholder is the decoded pixels themselves, at most 32 by 32, which the image draws on a
// small canvas scaled by CSS. Encoding them into a PNG data: URL, as before, was about 15 percent
// of what the page allocated while scrolling.

import { thumbHashToRGBA } from 'thumbhash';

export type Placeholder = { w: number; h: number; rgba: Uint8ClampedArray<ArrayBuffer> };

export const MAX_CACHED = 500;

export type IdleDeadline = { timeRemaining: () => number; didTimeout: boolean };
export type Schedule = (fn: (deadline: IdleDeadline) => void) => void;

// What one idle slice may still decode in: a decode started with less than this left could run
// past the end of the slice.
const MIN_LEFT_MS = 2;
// When the browser has no idle callback, a timer slice of this length stands in for one.
const FALLBACK_SLICE_MS = 8;
// The longest a queued hash waits for an idle moment on a busy page.
const IDLE_TIMEOUT_MS = 500;

// A Map keeps insertion order, so its first key is the least recently used one.
const cache = new Map<string, Placeholder | null>();

export function cachedPlaceholder(hash: string): Placeholder | null | undefined {
	const url = cache.get(hash);
	if (url === undefined) return undefined;
	cache.delete(hash);
	cache.set(hash, url);
	return url;
}

// A valid ThumbHash is at least five bytes; anything shorter, or text that is not base64, has no
// placeholder (null) and the image keeps the plain placeholder colour.
export function decodePlaceholder(hash: string): Placeholder | null {
	const hit = cachedPlaceholder(hash);
	if (hit !== undefined) return hit;
	let ph: Placeholder | null;
	try {
		// Byte by byte, and a view over the decoder's own buffer: `from` walked both with an
		// iterator, an object per byte, and copied the pixels.
		const text = atob(hash);
		const bytes = new Uint8Array(text.length);
		for (let i = 0; i < text.length; i++) bytes[i] = text.charCodeAt(i);
		if (bytes.length < 5) ph = null;
		else {
			const { w, h, rgba } = thumbHashToRGBA(bytes);
			const pixels = new Uint8ClampedArray(
				rgba.buffer as ArrayBuffer,
				rgba.byteOffset,
				rgba.length
			);
			ph = { w, h, rgba: pixels };
		}
	} catch {
		ph = null;
	}
	cache.set(hash, ph);
	while (cache.size > MAX_CACHED) cache.delete(cache.keys().next().value as string);
	return ph;
}

type Job = { hash: string; done: (ph: Placeholder | null) => void };
const queue = new Set<Job>();
let scheduled = false;

export const browserSchedule: Schedule = (fn) => {
	if (typeof requestIdleCallback === 'function') {
		requestIdleCallback(fn, { timeout: IDLE_TIMEOUT_MS });
	} else {
		const start = Date.now();
		setTimeout(
			() =>
				fn({ timeRemaining: () => FALLBACK_SLICE_MS - (Date.now() - start), didTimeout: false }),
			1
		);
	}
};

function drain(deadline: IdleDeadline, schedule: Schedule): void {
	scheduled = false;
	// At least one decode per slice, so a page that is never idle still gets its placeholders.
	let first = true;
	for (const job of queue) {
		if (!first && deadline.timeRemaining() < MIN_LEFT_MS) break;
		first = false;
		queue.delete(job);
		job.done(decodePlaceholder(job.hash));
	}
	if (queue.size > 0) {
		scheduled = true;
		schedule((d) => drain(d, schedule));
	}
}

// Calls done with the hash's placeholder: at once when it is cached, otherwise from an idle slice.
// The returned function cancels a request not answered yet.
export function requestPlaceholder(
	hash: string,
	done: (ph: Placeholder | null) => void,
	schedule: Schedule = browserSchedule
): () => void {
	const hit = cachedPlaceholder(hash);
	if (hit !== undefined) {
		done(hit);
		return () => {};
	}
	const job: Job = { hash, done };
	queue.add(job);
	if (!scheduled) {
		scheduled = true;
		schedule((d) => drain(d, schedule));
	}
	return () => queue.delete(job);
}

// One observer for every image: calls fn once, when the element comes within a screen of the
// viewport. Returns a function that stops watching.
const nearby = new Map<Element, () => void>();
let observer: IntersectionObserver | null = null;

export function whenNear(el: Element, fn: () => void): () => void {
	if (typeof IntersectionObserver !== 'function') {
		fn();
		return () => {};
	}
	observer ??= new IntersectionObserver(
		(entries) => {
			for (const entry of entries) {
				if (!entry.isIntersecting) continue;
				const call = nearby.get(entry.target);
				nearby.delete(entry.target);
				observer?.unobserve(entry.target);
				call?.();
			}
		},
		{ rootMargin: '100% 0px' }
	);
	nearby.set(el, fn);
	observer.observe(el);
	return () => {
		nearby.delete(el);
		observer?.unobserve(el);
	};
}

// Calls fn once the page has painted its first frame, at once when it has. A canvas drawn before
// it waits inside putImageData for the browser's graphics to start, which on a cold start held the
// main thread for 0.6 to 3 s; the canvas is not on screen before that paint anyway.
const unpainted: (() => void)[] = [];
let painted = false;

export function whenPainted(fn: () => void): void {
	if (painted || typeof PerformanceObserver !== 'function') return fn();
	if (performance.getEntriesByType('paint').length > 0) {
		painted = true;
		return fn();
	}
	unpainted.push(fn);
	if (unpainted.length > 1) return;
	const paints = new PerformanceObserver(() => {
		paints.disconnect();
		painted = true;
		for (const waiting of unpainted.splice(0)) waiting();
	});
	paints.observe({ type: 'paint' });
}

// For tests: forgets every decoded hash, every queued request and the first paint.
export function clearPlaceholders(): void {
	cache.clear();
	queue.clear();
	scheduled = false;
	unpainted.length = 0;
	painted = false;
}
