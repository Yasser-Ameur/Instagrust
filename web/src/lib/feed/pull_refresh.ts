// Pull to refresh on a touch screen: a drag down of PULL_DISTANCE px that starts with the page at
// its top, mostly vertical, asks the feed for newer posts once the finger lifts. The browser's own
// overscroll refresh is held off while the watch runs, so the page does not reload instead.

export const PULL_DISTANCE = 72;

type Touching = Pick<EventTarget, 'addEventListener' | 'removeEventListener'>;

export function watchPull(
	onPull: () => void,
	target: Touching = window,
	atTop: () => boolean = () => window.scrollY <= 0
): () => void {
	let from: { x: number; y: number } | null = null;
	let dy = 0;
	const start = (e: Event): void => {
		const t = (e as TouchEvent).touches;
		from = t.length === 1 && atTop() ? { x: t[0].clientX, y: t[0].clientY } : null;
		dy = 0;
	};
	const move = (e: Event): void => {
		const t = (e as TouchEvent).touches;
		if (!from || t.length !== 1) return;
		if (!atTop()) {
			from = null;
			return;
		}
		const x = t[0].clientX - from.x;
		dy = Math.abs(x) > Math.abs(t[0].clientY - from.y) ? 0 : t[0].clientY - from.y;
	};
	const end = (): void => {
		const pulled = from !== null && dy >= PULL_DISTANCE;
		from = null;
		dy = 0;
		if (pulled) onPull();
	};
	const cancel = (): void => {
		from = null;
		dy = 0;
	};
	if (typeof document !== 'undefined')
		document.documentElement.style.overscrollBehaviorY = 'contain';
	target.addEventListener('touchstart', start, { passive: true });
	target.addEventListener('touchmove', move, { passive: true });
	target.addEventListener('touchend', end);
	target.addEventListener('touchcancel', cancel);
	return () => {
		target.removeEventListener('touchstart', start);
		target.removeEventListener('touchmove', move);
		target.removeEventListener('touchend', end);
		target.removeEventListener('touchcancel', cancel);
		if (typeof document !== 'undefined') document.documentElement.style.overscrollBehaviorY = '';
	};
}
