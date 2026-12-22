// How the home feed's page follows a change of its list while the way back renders the kept window
// (the posts from `from` on), and how each step of the fill above it keeps the post on screen still.

export type Shown = { ids: readonly string[]; from: number; hasEarlier: boolean };

// Where the rendered window starts in the next list, and how many posts the change put above the
// reader that are new: posts absent from the list before it, above its first post. Posts of the
// kept list above the window are not new, nor is a page loaded back above (the top of the feed was
// out of the window, where no refresh prepends), nor a list that shares no post with the one
// before (newer posts kept apart, or the window replaced).
export function rebase(prev: Shown, next: readonly string[]): { from: number; fresh: number } {
	const old = new Set(prev.ids);
	let fresh = 0;
	while (fresh < next.length && !old.has(next[fresh])) fresh++;
	if (prev.hasEarlier || fresh === next.length) fresh = 0;
	if (prev.from === 0) return { from: 0, fresh };
	const kept = new Set(next);
	const first = prev.ids.slice(prev.from).find((id) => kept.has(id));
	return { from: first === undefined ? 0 : next.indexOf(first), fresh };
}

// The post on screen moved by `shift` px after a change of the list, down for a positive shift.
// The browser lands a scroll on whole pixels, so the spacer grows by the fraction that brings the
// shift up to a whole pixel (`pad`, under a pixel) and the page scrolls that many pixels.
export function alignShift(shift: number): { pad: number; scroll: number } {
	// A shift within a hundredth of a whole pixel is that pixel: measuring rounds that much.
	const near = Math.round(shift);
	if (Math.abs(shift - near) < 0.01) return { pad: 0, scroll: near };
	const scroll = Math.ceil(shift);
	return { pad: scroll - shift, scroll };
}

// A step of the fill puts `added` px above the window. The spacer gives up that height; whatever
// it did not stand for (posts published while the reader was away, which were not on the page
// when the reader left) is scrolled past in the same frame, so the post on screen stays. The
// browser lands a scroll on whole pixels, so the scroll is rounded up to one and the fraction goes
// back into the spacer: the page below moves by exactly the pixels scrolled.
export function fillStep(spacer: number, added: number): { spacer: number; scroll: number } {
	const over = added - spacer;
	if (over <= 0) return { spacer: spacer - added, scroll: 0 };
	const scroll = Math.ceil(over);
	return { spacer: scroll - over, scroll };
}
