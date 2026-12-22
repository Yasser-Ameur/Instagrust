// The window's size for the layout, from a believed height rather than the current one.
//
// A keyboard that shrinks the layout viewport (Firefox for Android, and any browser without
// `interactive-widget=resizes-visual`) makes the current height lie while it is open: a media query
// on it put sign in in two columns at 960 x 600 as the keyboard opened. A keyboard takes height
// only, so a height that grows is believed at once, and a height that shrinks only once no field has
// focus, none has lost it in the last 2 s (a keyboard may close late), and the size has been still.
// A rotation is a turn of the screen itself, never a change of width. With a field focused, or
// within 2 s of focus leaving one, it takes the largest of the height last believed in the new
// orientation, the screen's height and the window's width before the turn, none of which a keyboard
// changes on a phone (an emulated viewport moves the screen with the window), and the window's
// height once the window has resized, until the rule above believes a smaller height. Otherwise it
// measures once the resizes have settled, unless a field took focus or lost it by then. Navigating
// between pages measures nothing.
// The shell writes the answer on the root element before any page renders.

// The short screen layout: a window at most this tall...
export const SHORT_MAX_HEIGHT = 500;
// ...and at least this wide, a phone in landscape from 568 x 320 up or a short desktop window.
export const SHORT_MIN_WIDTH = 568;

// The class on the root element that turns the short screen layout on (forms.css).
export const SHORT_CLASS = 'short-screen';

// Whether a window of `width` x `height` CSS px takes the short screen layout.
export function isShort(width: number, height: number): boolean {
	return height <= SHORT_MAX_HEIGHT && width >= SHORT_MIN_WIDTH;
}

// What the watch needs of the browser, so it can be tested without one.
export type SizeEnv = {
	width(): number;
	height(): number;
	// Whether the screen itself is in landscape, whatever the window's shape.
	landscape(): boolean;
	// The screen's height in its current orientation, which no keyboard changes.
	screenHeight(): number;
	// Whether a field that opens an on screen keyboard has focus.
	editing(): boolean;
	now(): number;
	apply(short: boolean, height: number): void;
	// `fromField` tells, for a focusout, whether focus left a field that opens a keyboard.
	on(
		type: 'resize' | 'focusout' | 'orientationchange',
		fn: (fromField: boolean) => void
	): () => void;
	// Runs `fn` after `ms`; the returned function cancels it.
	later(fn: () => void, ms: number): () => void;
};

// What the watch reads of `screen`; `orientation` is missing in older Safari.
export type ScreenLike = { width: number; height: number; orientation?: { type: string } | null };

// Whether the screen is in landscape: from `screen.orientation`, else from `window.orientation`
// (older Safari, whose `screen.width` and `screen.height` do not swap), else from its shape.
export function screenLandscape(s: ScreenLike, windowOrientation: number | undefined): boolean {
	if (s.orientation) return s.orientation.type.startsWith('landscape');
	if (typeof windowOrientation === 'number') return Math.abs(windowOrientation) === 90;
	return s.width > s.height;
}

// The screen's height in an orientation: its short side in landscape, its long side in portrait.
export function screenSide(s: ScreenLike, landscape: boolean): number {
	return (landscape ? Math.min : Math.max)(s.width, s.height);
}

// How long after focus leaves the fields a smaller height may still be a keyboard closing.
export const SHRINK_AFTER_BLUR_MS = 2000;

// Applies the layout now and whenever the believed height or the width changes, a smaller height
// once the size has been still for `settleMs`. Returns a function that stops watching.
export function watchWindowSize(env: SizeEnv, settleMs: number): () => void {
	let landscape = env.landscape();
	// The height last believed in each orientation.
	const believed = new Map<boolean, number>();
	let height = env.height();
	if (env.editing()) height = Math.max(height, env.screenHeight());
	else believed.set(landscape, height);
	let shown = '';
	const show = () => {
		const short = isShort(env.width(), height);
		if (`${short} ${height}` === shown) return;
		shown = `${short} ${height}`;
		env.apply(short, height);
	};
	const believe = (h: number) => {
		height = h;
		believed.set(landscape, h);
		show();
	};
	show();

	let lastBlur = -Infinity;
	let lastResize = -Infinity;
	let cancel = () => {};
	const at = (time: number, fn: () => void) => {
		cancel();
		cancel = env.later(fn, Math.max(0, time - env.now()));
	};
	// A smaller height is believed only with no field focused, none for 2 s, and the size still.
	const check = () => {
		const h = env.height();
		if (h >= height || env.editing()) return;
		const ready = lastBlur + SHRINK_AFTER_BLUR_MS;
		if (env.now() < ready) at(ready, check);
		else believe(h);
	};
	// The window's width before the latest resize: in portrait, the screen's short side.
	let width = env.width();
	// The window's width when the latest turn began.
	let turnFrom = 0;
	// What a turn takes for the height while a keyboard may be open: no height a keyboard can change,
	// and the window's height only once the window has resized (its width has changed).
	const estimate = () => {
		const e = Math.max(believed.get(landscape) ?? 0, env.screenHeight(), turnFrom);
		return env.width() === turnFrom ? e : Math.max(env.height(), e);
	};
	// Whether a keyboard may be open: a field has focus, or one lost it in the last 2 s.
	const keyboard = () => env.editing() || env.now() < lastBlur + SHRINK_AFTER_BLUR_MS;
	// A rotation with no field focused for 2 s, measured once its resizes have settled, unless a field
	// took focus or lost it meanwhile.
	let turning = false;
	const turned = () => {
		turning = false;
		if (!keyboard()) return believe(env.height());
		height = estimate();
		show();
		at(lastBlur + SHRINK_AFTER_BLUR_MS, check);
	};
	const onResize = () => {
		lastResize = env.now();
		const before = width;
		width = env.width();
		const turnedTo = env.landscape();
		if (turnedTo !== landscape) {
			landscape = turnedTo;
			turnFrom = before;
			turning = !keyboard();
			if (!turning) {
				// A keyboard may still be open: no height it can change is taken, and `check` believes a
				// smaller one later.
				height = estimate();
				show();
				// The window has not resized yet: its height is still the old orientation's.
				if (width === before) return;
			}
		}
		if (turning) {
			at(lastResize + settleMs, turned);
			return;
		}
		const h = env.height();
		if (h > height) believe(h);
		else show();
		if (h < height) at(lastResize + settleMs, check);
	};
	const onFocusOut = (fromField: boolean) => {
		if (!fromField) return;
		lastBlur = env.now();
		if (!turning) at(lastBlur + SHRINK_AFTER_BLUR_MS, check);
	};
	const stopResize = env.on('resize', onResize);
	const stopFocus = env.on('focusout', onFocusOut);
	// `orientationchange` comes before the window has its new size, so it is read once the window has
	// settled; a resize in between handles the turn first.
	let cancelTurn = () => {};
	const stopTurn = env.on('orientationchange', () => {
		cancelTurn();
		cancelTurn = env.later(onResize, settleMs);
	});
	return () => {
		stopResize();
		stopFocus();
		stopTurn();
		cancelTurn();
		cancel();
	};
}
