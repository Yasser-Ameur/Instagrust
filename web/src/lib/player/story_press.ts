// A press on the story frame. The pointer is captured on press, so letting go anywhere, on the
// frame or off it, ends the press on the frame; a cancel or a lost capture ends it without a tap.
// The context menu (a long press on a phone) and the browser's image drag are held back on the
// frame alone. A drag down of
// SWIPE_DOWN px, more down than across, ends the press without a tap and calls onSwipeDown, which
// closes the viewer. Returns the function that takes the listeners off again.
import type { StoryViewer } from './story_viewer.svelte.ts';

export const SWIPE_DOWN = 90;

export function storyPress(
	viewer: Pick<StoryViewer, 'press' | 'letGo'>,
	rtl: () => boolean,
	onSwipeDown: () => void = () => {}
): (frame: HTMLElement) => () => void {
	return (frame) => {
		let from: { x: number; y: number } | null = null;
		const down = (event: PointerEvent): void => {
			if (!event.isPrimary || (event.target as HTMLElement).closest('button, a')) return;
			try {
				frame.setPointerCapture(event.pointerId);
			} catch {
				// A pointer the browser no longer knows: the press still counts as one.
			}
			from = { x: event.clientX, y: event.clientY };
			viewer.press(event.clientX);
		};
		const up = (event: PointerEvent): void => {
			const dy = from ? event.clientY - from.y : 0;
			const dx = from ? event.clientX - from.x : 0;
			from = null;
			if (dy >= SWIPE_DOWN && dy > Math.abs(dx)) {
				viewer.letGo(false);
				onSwipeDown();
				return;
			}
			viewer.letGo(true, frame.getBoundingClientRect(), rtl());
		};
		const cancel = (): void => {
			from = null;
			viewer.letGo(false);
		};
		const menu = (event: Event): void => event.preventDefault();
		const listeners: [string, (event: never) => void][] = [
			['pointerdown', down],
			['pointerup', up],
			['pointercancel', cancel],
			['lostpointercapture', cancel],
			['contextmenu', menu],
			// A mouse drag on the photo would otherwise start the browser's image drag and cancel the press.
			['dragstart', menu]
		];
		for (const [type, fn] of listeners) frame.addEventListener(type, fn as EventListener);
		return () => {
			for (const [type, fn] of listeners) frame.removeEventListener(type, fn as EventListener);
		};
	};
}
