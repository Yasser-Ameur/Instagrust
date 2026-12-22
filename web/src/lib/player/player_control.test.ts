// The player's attach, play and release, driven with a stand-in element and a stand-in attach
// whose answer comes when the test says. A release makes every attach still on its way stale: when
// it resolves it lets go of what it made and changes nothing.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PlayerControl, type Video } from './control.svelte.ts';

class FakeVideo implements Video {
	currentTime = 0;
	readyState = 0;
	muted = true;
	paused = true;
	play = vi.fn(async () => {
		this.paused = false;
	});
	pause = vi.fn(() => {
		this.paused = true;
	});
}

type Pending = { resolve: (cleanup: () => void) => void; reject: (e: unknown) => void };

function setup() {
	const pending: Pending[] = [];
	const cleanups: ReturnType<typeof vi.fn>[] = [];
	const videos = [new FakeVideo()];
	const control = new PlayerControl({
		video: () => videos.at(-1),
		url: () => 'https://media.example.org/m/master.m3u8',
		attach: () =>
			new Promise<() => void>((resolve, reject) => {
				pending.push({ resolve, reject });
			}),
		unsupported: () => false
	});
	// Each attach's own cleanup, so a test can tell which one ran.
	const answer = (i: number) => {
		const cleanup = vi.fn();
		cleanups[i] = cleanup;
		pending[i].resolve(cleanup);
		return cleanup;
	};
	return { control, pending, answer, cleanups, videos };
}

beforeEach(() =>
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] })
);
afterEach(() => vi.useRealTimers());

describe('PlayerControl attach', () => {
	it('plays once the stream is attached', async () => {
		const { control, answer, videos } = setup();
		const playing = control.play(false);
		expect(control.phase).toBe('attaching');
		answer(0);
		await playing;
		expect(control.phase).toBe('playing');
		expect(videos[0].play).toHaveBeenCalledTimes(1);
	});

	it('lets a stale attach go when a release came first, and leaves the new one alone', async () => {
		const { control, pending, answer, videos } = setup();
		const first = control.play(true);
		// The reader swipes away before the import resolves: released, a new element in place.
		control.release();
		expect(control.phase).toBe('poster');
		expect(control.element).toBe(1);
		videos.push(new FakeVideo());
		// And back before it resolves.
		const second = control.play(true);
		expect(pending).toHaveLength(2);
		const stale = answer(0);
		await first;
		expect(stale).toHaveBeenCalledTimes(1);
		expect(control.phase).toBe('attaching');
		const fresh = answer(1);
		await second;
		expect(control.phase).toBe('playing');
		expect(fresh).not.toHaveBeenCalled();
		expect(videos[0].play).not.toHaveBeenCalled();
		expect(videos[1].play).toHaveBeenCalledTimes(1);
	});

	it('does not turn a stale attach that failed into a failure', async () => {
		const { control, pending, answer, videos } = setup();
		const first = control.play(true);
		control.release();
		videos.push(new FakeVideo());
		const second = control.play(true);
		pending[0].reject(new Error('import failed'));
		await first;
		expect(control.phase).toBe('attaching');
		answer(1);
		await second;
		expect(control.phase).toBe('playing');
	});

	it('lets go of its stream once, however many times it is released or fails', async () => {
		const { control, answer } = setup();
		const playing = control.play(false);
		const cleanup = answer(0);
		await playing;
		control.fail();
		control.release();
		control.destroy();
		expect(cleanup).toHaveBeenCalledTimes(1);
	});

	it('lets go of what an attach made when the player is gone before it resolves', async () => {
		const { control, answer } = setup();
		const playing = control.play(false);
		control.destroy();
		const cleanup = answer(0);
		await playing;
		expect(cleanup).toHaveBeenCalledTimes(1);
	});
});

const refused = () => new DOMException('play() needs a gesture', 'NotAllowedError');

function refusing(over: { muted?: boolean } = {}) {
	const video = new FakeVideo();
	video.play = vi.fn(async () => {
		throw refused();
	});
	const onrefused = vi.fn();
	const onsoundrefused = vi.fn();
	const control = new PlayerControl({
		video: () => video,
		url: () => 'https://media.example.org/m/master.m3u8',
		attach: async () => () => {},
		unsupported: () => false,
		muted: () => over.muted,
		onrefused,
		onsoundrefused
	});
	return { control, video, onrefused, onsoundrefused };
}

describe('PlayerControl when the browser refuses play()', () => {
	it('goes back to its poster with the Play button, and never says it failed', async () => {
		const { control, video, onrefused } = refusing();
		await control.play(true);
		expect(control.phase).toBe('poster');
		expect(control.element).toBe(1);
		expect(onrefused).toHaveBeenCalledTimes(1);
		await vi.advanceTimersByTimeAsync(15_000);
		expect(control.phase).toBe('poster');
		expect(video.play).toHaveBeenCalledTimes(1);
	});

	it('tries muted first when sound was refused, then back to the poster when that is refused too', async () => {
		const { control, video, onrefused, onsoundrefused } = refusing({ muted: false });
		await control.play(true);
		expect(onsoundrefused).toHaveBeenCalledTimes(1);
		expect(video.muted).toBe(true);
		expect(video.play).toHaveBeenCalledTimes(2);
		expect(control.phase).toBe('poster');
		expect(onrefused).toHaveBeenCalledTimes(1);
	});

	it('keeps playing state when play() was only interrupted by a pause', async () => {
		const { control, video, onrefused } = refusing();
		video.play = vi.fn(async () => {
			throw new DOMException('interrupted by pause()', 'AbortError');
		});
		await control.play(true);
		expect(control.phase).toBe('playing');
		expect(onrefused).not.toHaveBeenCalled();
	});
});

describe('PlayerControl no picture timer', () => {
	function hanging() {
		const video = new FakeVideo();
		// A playlist that never answers: play() neither resolves nor rejects.
		video.play = vi.fn(() => new Promise<void>(() => {}));
		const control = new PlayerControl({
			video: () => video,
			url: () => 'https://media.example.org/m/master.m3u8',
			attach: async () => () => {},
			unsupported: () => false
		});
		return { control, video };
	}

	it('is not armed by the attach alone', async () => {
		const { control } = hanging();
		void control.play(false);
		await vi.advanceTimersByTimeAsync(15_000);
		expect(control.phase).toBe('playing');
	});

	it('is armed when playback waits for data, and fails with no picture ten seconds on', async () => {
		const { control } = hanging();
		void control.play(false);
		await vi.advanceTimersByTimeAsync(0);
		control.waiting();
		await vi.advanceTimersByTimeAsync(9_900);
		expect(control.phase).toBe('playing');
		await vi.advanceTimersByTimeAsync(200);
		expect(control.phase).toBe('failed');
	});

	it('is armed after a play() that resolved, and leaves a video with a picture alone', async () => {
		const video = new FakeVideo();
		const control = new PlayerControl({
			video: () => video,
			url: () => 'https://media.example.org/m/master.m3u8',
			attach: async () => () => {},
			unsupported: () => false
		});
		await control.play(false);
		await vi.advanceTimersByTimeAsync(10_100);
		expect(control.phase).toBe('failed');

		const shown = new FakeVideo();
		shown.readyState = 4;
		const fine = new PlayerControl({
			video: () => shown,
			url: () => 'https://media.example.org/m/master.m3u8',
			attach: async () => () => {},
			unsupported: () => false
		});
		await fine.play(false);
		await vi.advanceTimersByTimeAsync(10_100);
		expect(fine.phase).toBe('playing');
	});
});

describe('PlayerControl stall', () => {
	function playingVideo() {
		const video = new FakeVideo();
		video.readyState = 4;
		const attach = vi.fn(async () => () => {});
		const control = new PlayerControl({
			video: () => video,
			url: () => 'https://media.example.org/m/master.m3u8',
			attach,
			unsupported: () => false
		});
		return { control, video, attach };
	}

	it('says so when the time has not moved for eight seconds while playing, with no event at all', async () => {
		// A native player that reports enough data and fires neither waiting nor stalled.
		const { control } = playingVideo();
		await control.play(false);
		await vi.advanceTimersByTimeAsync(7_000);
		expect(control.stalled).toBe(false);
		await vi.advanceTimersByTimeAsync(1_500);
		expect(control.stalled).toBe(true);
	});

	it('uses the same rule after a waiting or stalled event, and clears once the time moves', async () => {
		const { control, video } = playingVideo();
		await control.play(false);
		video.currentTime = 3;
		await vi.advanceTimersByTimeAsync(1_000);
		control.waiting();
		await vi.advanceTimersByTimeAsync(8_500);
		expect(control.stalled).toBe(true);
		video.currentTime = 3.6;
		await vi.advanceTimersByTimeAsync(1_000);
		expect(control.stalled).toBe(false);
	});

	it('never says so for a video that plays on, or one the reader paused', async () => {
		const { control, video } = playingVideo();
		await control.play(false);
		for (let s = 1; s <= 20; s++) {
			video.currentTime = s;
			await vi.advanceTimersByTimeAsync(1_000);
		}
		expect(control.stalled).toBe(false);
		video.pause();
		await vi.advanceTimersByTimeAsync(20_000);
		expect(control.stalled).toBe(false);
	});

	it('loads the stream again at the time it stalled at on Try again', async () => {
		const { control, video, attach } = playingVideo();
		await control.play(false);
		video.currentTime = 12.5;
		await vi.advanceTimersByTimeAsync(9_000);
		expect(control.stalled).toBe(true);
		control.retry();
		video.currentTime = 0;
		await vi.advanceTimersByTimeAsync(0);
		expect(attach).toHaveBeenCalledTimes(2);
		expect(video.currentTime).toBe(12.5);
		expect(control.stalled).toBe(false);
		expect(control.phase).toBe('playing');
	});
});

describe('PlayerControl in picture in picture or full screen', () => {
	function pinnedVideo() {
		const video = new FakeVideo();
		video.readyState = 4;
		const cleanup = vi.fn();
		let pinned = true;
		const control = new PlayerControl({
			video: () => video,
			url: () => 'https://media.example.org/m/master.m3u8',
			attach: async () => cleanup,
			unsupported: () => false,
			pinned: () => pinned
		});
		return { control, video, cleanup, unpin: () => (pinned = false) };
	}

	it('is neither released nor paused while it is', async () => {
		const { control, video, cleanup } = pinnedVideo();
		await control.play(false);
		control.release();
		control.pause();
		expect(control.phase).toBe('playing');
		expect(video.pause).not.toHaveBeenCalled();
		expect(cleanup).not.toHaveBeenCalled();
	});

	it('is released once it leaves that state outside the window, and paused when only not wanted', async () => {
		const outside = pinnedVideo();
		await outside.control.play(false);
		outside.unpin();
		outside.control.unpinned({ kept: false, wanted: false });
		expect(outside.control.phase).toBe('poster');
		expect(outside.cleanup).toHaveBeenCalledTimes(1);

		const near = pinnedVideo();
		await near.control.play(false);
		near.unpin();
		near.control.unpinned({ kept: true, wanted: false });
		expect(near.control.phase).toBe('playing');
		expect(near.video.pause).toHaveBeenCalledTimes(1);
	});
});
