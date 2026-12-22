// A press on the story frame, driven through the listeners the page puts on it: the pointer is
// captured on press, a cancel or a lost capture ends a hold without a tap, a short press is a tap,
// and the context menu is held back on the frame.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PostView } from '#lib/api/types.ts';
import { HOLD_MS } from './story_clock.ts';
import { SWIPE_DOWN, storyPress } from './story_press.ts';
import { StoryViewer } from './story_viewer.svelte.ts';

const ids = ['1', '2', '3'];

function frame() {
	const node = new EventTarget() as EventTarget & {
		setPointerCapture: ReturnType<typeof vi.fn>;
		getBoundingClientRect: () => { left: number; width: number };
		closest: () => null;
	};
	node.setPointerCapture = vi.fn();
	node.getBoundingClientRect = () => ({ left: 0, width: 300 });
	node.closest = () => null;
	return node;
}

function pointer(type: string, clientX = 250, clientY?: number): Event {
	return Object.assign(new Event(type, { cancelable: true }), {
		isPrimary: true,
		pointerId: 7,
		clientX,
		clientY
	});
}

async function setup(onSwipeDown?: () => void) {
	const viewer = new StoryViewer({
		fetch: async () => ({ stories: ids.map((id) => ({ id }) as PostView), serverNow: null }),
		now: () => 0
	});
	await viewer.load('5');
	const node = frame();
	const stop = storyPress(viewer, () => false, onSwipeDown)(node as unknown as HTMLElement);
	return { viewer, node, stop };
}

beforeEach(() => vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] }));
afterEach(() => vi.useRealTimers());

describe('storyPress', () => {
	it('captures the pointer on press, so letting go off the frame still ends the press here', async () => {
		const { node } = await setup();
		node.dispatchEvent(pointer('pointerdown'));
		expect(node.setPointerCapture).toHaveBeenCalledWith(7);
	});

	it('ends a hold on pointercancel without a tap', async () => {
		const { viewer, node } = await setup();
		node.dispatchEvent(pointer('pointerdown'));
		await vi.advanceTimersByTimeAsync(HOLD_MS + 50);
		expect(viewer.held).toBe(true);
		node.dispatchEvent(pointer('pointercancel'));
		expect(viewer.held).toBe(false);
		expect(viewer.current).toBe(0);
	});

	it('ends a hold when the capture is lost, without a tap', async () => {
		const { viewer, node } = await setup();
		node.dispatchEvent(pointer('pointerdown'));
		await vi.advanceTimersByTimeAsync(HOLD_MS + 50);
		node.dispatchEvent(pointer('lostpointercapture'));
		expect(viewer.held).toBe(false);
		expect(viewer.current).toBe(0);
	});

	it('takes a short press let go on the frame as a tap, forward on the right', async () => {
		const { viewer, node } = await setup();
		node.dispatchEvent(pointer('pointerdown', 250));
		node.dispatchEvent(pointer('pointerup', 250));
		expect(viewer.current).toBe(1);
	});

	it('holds back the context menu on the frame, and lets go of every listener when removed', async () => {
		const { viewer, node, stop } = await setup();
		const menu = new Event('contextmenu', { cancelable: true });
		node.dispatchEvent(menu);
		expect(menu.defaultPrevented).toBe(true);
		stop();
		node.dispatchEvent(pointer('pointerdown', 250));
		node.dispatchEvent(pointer('pointerup', 250));
		expect(viewer.current).toBe(0);
	});

	it('holds back the browser image drag, so a mouse drag is not cancelled', async () => {
		const { node } = await setup();
		const drag = new Event('dragstart', { cancelable: true });
		node.dispatchEvent(drag);
		expect(drag.defaultPrevented).toBe(true);
	});

	it('closes on a drag down, with no tap to the next story', async () => {
		const close = vi.fn();
		const { viewer, node } = await setup(close);
		node.dispatchEvent(pointer('pointerdown', 250, 100));
		node.dispatchEvent(pointer('pointerup', 255, 100 + SWIPE_DOWN));
		expect(close).toHaveBeenCalledTimes(1);
		expect(viewer.current).toBe(0);
	});

	it('does not close on a short drag, a sideways drag or a drag up', async () => {
		const close = vi.fn();
		const { viewer, node } = await setup(close);
		node.dispatchEvent(pointer('pointerdown', 250, 100));
		node.dispatchEvent(pointer('pointerup', 250, 100 + SWIPE_DOWN - 1));
		expect(viewer.current).toBe(1);
		node.dispatchEvent(pointer('pointerdown', 50, 100));
		node.dispatchEvent(pointer('pointerup', 250, 100 + SWIPE_DOWN));
		node.dispatchEvent(pointer('pointerdown', 250, 300));
		node.dispatchEvent(pointer('pointerup', 250, 100));
		expect(close).not.toHaveBeenCalled();
	});
});
