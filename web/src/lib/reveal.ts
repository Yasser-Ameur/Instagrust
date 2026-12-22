// Where to scroll when the on screen keyboard takes part of the screen. The browser brings the
// focused field into view and stops there, so the form's submit control can stay under the
// keyboard although both would fit. The shell asks this function how far to scroll the page so
// that the field shows in full and its submit shows too whenever both fit in the room the keyboard
// and the sticky header leave; when they cannot both fit, the field wins and the submit is one
// scroll further on.

import { KEYBOARD_SHARE } from './keyboard.ts';

// A span on screen, in CSS pixels from the top of the layout viewport.
export type Span = { top: number; bottom: number };

// The clearance kept between a revealed span and the edges of the room, as the scroll padding
// keeps below the header; it narrows when the span only just fits.
export const MARGIN = 8;

// How far to scroll the page, positive downwards, so `field` and, when both fit, `submit` lie
// inside `view`. Rounded outwards, because the browser lands a scroll on whole pixels.
export function revealScroll(view: Span, field: Span, submit: Span | null): number {
	const room = view.bottom - view.top;
	const both = submit && {
		top: Math.min(field.top, submit.top),
		bottom: Math.max(field.bottom, submit.bottom)
	};
	const target = both && both.bottom - both.top <= room ? both : field;
	const height = target.bottom - target.top;
	// A field taller than the room, a long caption on a landscape phone, shows from its top, rounded
	// so the top stays inside the room.
	if (height > room) return Math.floor(target.top - view.top);
	// When the field and the submit cannot both show, the field goes to the edge of the room on the
	// submit's far side, so the submit is as near as it can be: one scroll away when the form allows.
	if (submit && target === field) {
		const clear = Math.min(MARGIN, room - height);
		return submit.top >= field.bottom
			? outward(field.top - view.top - clear)
			: outward(field.bottom - view.bottom + clear);
	}
	// The field's side keeps its clearance first: the browser scrolls a focused field that sits
	// inside the scroll padding, and that scroll would push the submit out of view.
	const slack = room - height;
	const fieldFirst = Math.min(MARGIN, slack);
	const other = Math.min(MARGIN, slack - fieldFirst);
	const fieldOnTop = field.top <= target.top;
	const top = fieldOnTop ? fieldFirst : other;
	const bottom = fieldOnTop ? other : fieldFirst;
	if (target.top < view.top + top) return outward(target.top - view.top - top);
	if (target.bottom > view.bottom - bottom) return outward(target.bottom - view.bottom + bottom);
	return 0;
}

export type Size = { width: number; height: number };

// How long the visual viewport must keep one size before a reveal: a keyboard opens in a few
// steps on some phones, and the reveal measures only its final room.
export const SETTLE_MS = 100;

// Whether a resize of the visual viewport while a field has focus asks for a reveal: a keyboard
// opening or closing, or a rotation. The browser's toolbar showing or hiding on a scroll is
// smaller than a keyboard and is left alone, so a reader scrolling away from the field is not
// pulled back to it. The line is a share of the height, so it holds at any zoom.
export function resized(was: Size, now: Size): boolean {
	const change = Math.abs(was.height - now.height);
	return was.width !== now.width || change > KEYBOARD_SHARE * Math.max(was.height, now.height);
}

function outward(dy: number): number {
	return dy > 0 ? Math.ceil(dy) : Math.floor(dy);
}
