// Whether the on screen keyboard shows. The header and the phone bar step aside only then: a field
// with focus is not enough, because a hardware keyboard on a touch screen opens none.
//
// A keyboard shrinks the visual viewport, and in some browsers (Firefox for Android) the layout
// viewport with it, so the measure compares the visual viewport with the tallest height seen at
// this width since the field took focus, the window's inner height included. Measuring reads the
// inner height, which forces a layout, and the visual viewport also resizes on the first touch
// scroll; a keyboard opens only for a field with focus, so the shell measures only while a field
// has focus or a keyboard shows, never in a scroll or touch handler.

// The share of the height a keyboard takes, at least: a smaller change is the browser's own
// toolbar (56 device px, 7 percent of a portrait phone and 14 percent of a landscape one, at any
// zoom), and the smallest keyboard of a phone takes about 40 percent in portrait. A share, not a
// pixel count, so the rule holds at 200 percent zoom, where a keyboard is under 150 CSS px.
export const KEYBOARD_SHARE = 0.2;

// What the last measure saw: the width, the tallest height at that width, and the answer.
export type Seen = { width: number; tallest: number; shown: boolean };

// The answer for a visual viewport of `width` x `height` with a window inner height of `inner`,
// given what was seen before (null when a field has just taken focus with no keyboard shown).
export function keyboardSeen(
	prev: Seen | null,
	width: number,
	height: number,
	inner: number
): Seen {
	const turned = prev !== null && prev.width !== width;
	const tallest = Math.max(prev && !turned ? prev.tallest : 0, inner, height);
	const lost = tallest - height > KEYBOARD_SHARE * tallest;
	// After a rotation, a layout that shrank with the keyboard cannot tell its new full height from
	// the keyboard's: the answer from before the turn stands until the height grows back.
	const shown = turned && inner <= height ? prev.shown : lost;
	return { width, tallest, shown };
}
