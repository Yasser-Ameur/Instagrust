// Keeps the post on screen in place while the list above it changes (pages loaded back or dropped
// by the memory bound, newer posts prepended). Browser only.

import type { ScrollAnchor } from './store.ts';

// The first post whose bottom edge is below the top of the viewport, and where its top edge is.
export function captureAnchor(list: HTMLElement | undefined): ScrollAnchor | null {
	if (!list) return null;
	for (const el of list.querySelectorAll<HTMLElement>('[data-entry]')) {
		const box = el.getBoundingClientRect();
		if (box.bottom > 0) return { id: el.dataset.entry ?? '', offset: box.top };
	}
	return null;
}

// Scrolls so the anchored post's top edge is back where it was.
export function restoreAnchor(list: HTMLElement | undefined, anchor: ScrollAnchor | null): void {
	if (!list || !anchor) return;
	const el = list.querySelector<HTMLElement>(`[data-entry="${CSS.escape(anchor.id)}"]`);
	if (!el) return;
	const shift = el.getBoundingClientRect().top - anchor.offset;
	if (Math.abs(shift) >= 1) window.scrollBy(0, shift);
}

// How far the anchored post's top edge is below where it was, or null when it is not in the list.
export function anchorShift(
	list: HTMLElement | undefined,
	anchor: ScrollAnchor | null
): number | null {
	if (!list || !anchor) return null;
	const el = list.querySelector<HTMLElement>(`[data-entry="${CSS.escape(anchor.id)}"]`);
	return el ? el.getBoundingClientRect().top - anchor.offset : null;
}

// The height of the list's leading posts that are not in `keep`, up to the first post kept: what
// a page dropped above (before the DOM changes) or loaded back above (after) takes on screen.
export function leadingHeight(list: HTMLElement | undefined, keep: Set<string>): number {
	// Nothing kept (the first page) answers 0 without measuring, which would force a layout.
	if (!list || keep.size === 0) return 0;
	const items = list.querySelectorAll<HTMLElement>('[data-entry]');
	if (items.length === 0) return 0;
	const top = items[0].getBoundingClientRect().top;
	for (const el of items) {
		if (keep.has(el.dataset.entry ?? '')) return el.getBoundingClientRect().top - top;
	}
	return 0;
}

// Past the last post, while more may load, the page footer is the only content in view (a reader
// who scrolled through the reserve below the list). A change above it would move it, a layout
// shift; the page scrolls by the same amount instead, so the footer stays where it was. Returns
// the footer's top edge when any of it is in view, else null.
function pageFooter(): HTMLElement | null {
	return document.querySelector<HTMLElement>('main ~ footer');
}

export function captureFooter(): number | null {
	const box = pageFooter()?.getBoundingClientRect();
	return box && box.top < window.innerHeight && box.bottom > 0 ? box.top : null;
}

export function restoreFooter(top: number | null): void {
	if (top === null) return;
	const now = pageFooter()?.getBoundingClientRect().top;
	if (now !== undefined && Math.abs(now - top) >= 1) window.scrollBy(0, now - top);
}

// Calls back with whether any of the page footer is in view, now and on each change. A list stops
// loading by itself while the footer is in view: the footer is held still there, so the end of
// the list would stay near and the loading would never stop. Returns the function that stops it.
export function watchFooter(onChange: (inView: boolean) => void): () => void {
	const footer = pageFooter();
	if (!footer) return () => {};
	const observer = new IntersectionObserver((entries) => {
		for (const e of entries) onChange(e.isIntersecting);
	});
	observer.observe(footer);
	return () => observer.disconnect();
}
