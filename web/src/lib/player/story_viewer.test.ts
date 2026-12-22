// The story viewer's state, driven without a browser: which story shows, when a photo's five
// seconds run, holds and taps, a change of user, and expiry, which only the server decides.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PostView } from '#lib/api/types.ts';
import { HOLD_MS, PHOTO_MS } from './story_clock.ts';
import { STORY_EXPIRED, STORY_REMOVED, StoryViewer } from './story_viewer.svelte.ts';

const HOUR = 3_600_000;
// The server's time in these tests; the client clock is set apart from it where a test says so.
const SERVER = Date.parse('2026-12-11T12:00:00Z');

function story(id: string, over: Partial<PostView> = {}): PostView {
	return {
		id,
		author: { id: '5', username: 'ana', display_name: 'Ana', avatar: null, is_private: false },
		kind: 'story',
		state: 'published',
		caption: '',
		media: [
			{
				id: `m${id}`,
				kind: 'image',
				state: 'ready',
				failure: null,
				width: 1080,
				height: 1920,
				duration_ms: null,
				thumbhash: null,
				renditions: [{ url: `https://media.example.org/m/i/${id}.jpg`, width: 1080, height: 1920 }],
				poster: null,
				hls: null
			}
		],
		created_at: new Date(SERVER - HOUR).toISOString(),
		published_at: new Date(SERVER - HOUR).toISOString(),
		expires_at: new Date(SERVER + 23 * HOUR).toISOString(),
		counts: { likes: 0, comments: 0 },
		liked: false,
		...over
	};
}

let mono = 0;
// Whether the stories answer carries a readable Date header: the server's time, which runs on
// with the monotonic clock here.
let dated = true;

// `lists` holds what each fetch of a user's stories answers, the last one repeating.
function viewer(lists: Record<string, PostView[] | PostView[][]>) {
	const asked: Record<string, number> = {};
	const fetch = vi.fn(async (userId: string) => {
		const all = lists[userId] ?? [];
		const answers = (Array.isArray(all[0]) ? all : [all]) as PostView[][];
		const n = (asked[userId] = (asked[userId] ?? -1) + 1);
		return {
			stories: answers[Math.min(n, answers.length - 1)],
			serverNow: dated ? SERVER + mono : null
		};
	});
	const v = new StoryViewer({ fetch, now: () => mono });
	return { v, fetch };
}

async function advance(ms: number) {
	mono += ms;
	await vi.advanceTimersByTimeAsync(ms);
}

beforeEach(() => {
	vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
	mono = 0;
	dated = true;
});
afterEach(() => vi.useRealTimers());

describe('a photo story', () => {
	it('runs its five seconds only from the moment its photo has loaded', async () => {
		const { v } = viewer({ '5': [story('1'), story('2')] });
		await v.load('5');
		await advance(PHOTO_MS + 1000);
		expect(v.current).toBe(0);
		v.photoLoaded();
		await advance(4900);
		expect(v.current).toBe(0);
		await advance(200);
		expect(v.current).toBe(1);
	});

	it('stops while paused or held and resumes with what was left', async () => {
		const { v } = viewer({ '5': [story('1'), story('2')] });
		await v.load('5');
		v.photoLoaded();
		await advance(2000);
		v.togglePause();
		await advance(10_000);
		expect(v.current).toBe(0);
		v.togglePause();
		await advance(2900);
		expect(v.current).toBe(0);
		await advance(200);
		expect(v.current).toBe(1);
	});
});

describe('a press on the story', () => {
	const box = { left: 0, width: 300 };

	it('is a hold from a quarter second, and a tap below it', async () => {
		const { v } = viewer({ '5': [story('1'), story('2'), story('3')] });
		await v.load('5');
		v.press(250);
		await advance(240);
		expect(v.held).toBe(false);
		v.letGo(true, box, false);
		expect(v.current).toBe(1);
		v.press(250);
		await advance(260);
		expect(v.held).toBe(true);
		v.letGo(true, box, false);
		expect(v.current).toBe(1);
	});

	it('held, pauses until let go, wherever it is let go, and never steps', async () => {
		const { v } = viewer({ '5': [story('1'), story('2')] });
		await v.load('5');
		v.photoLoaded();
		v.press(250);
		await advance(HOLD_MS + 350);
		expect(v.held).toBe(true);
		await advance(PHOTO_MS);
		expect(v.current).toBe(0);
		// Let go off the frame: with the pointer captured, the frame still gets the pointerup.
		v.letGo(true, box, false);
		expect(v.held).toBe(false);
		expect(v.current).toBe(0);
		await advance(PHOTO_MS);
		expect(v.current).toBe(1);
	});

	it('cancelled or its capture lost, ends the hold without a tap', async () => {
		const { v } = viewer({ '5': [story('1'), story('2'), story('3')] });
		await v.load('5');
		v.press(250);
		await advance(HOLD_MS + 50);
		v.letGo(false);
		expect(v.held).toBe(false);
		v.press(250);
		v.letGo(false);
		expect(v.current).toBe(0);
	});

	it('short, is a tap: the left third goes back, the rest forward', async () => {
		const { v } = viewer({ '5': [story('1'), story('2'), story('3')] });
		await v.load('5');
		v.press(250);
		v.letGo(true, box, false);
		expect(v.current).toBe(1);
		v.press(20);
		v.letGo(true, box, false);
		expect(v.current).toBe(0);
	});
});

describe('a start after a full page load', () => {
	it('starts at the story the reader was on, or the last one when fewer are left', async () => {
		const { v } = viewer({ '5': [story('1'), story('2'), story('3')], '6': [story('7')] });
		await v.load('5', 2);
		expect(v.current).toBe(2);
		await v.load('6', 2);
		expect(v.current).toBe(0);
		await v.load('5');
		expect(v.current).toBe(0);
	});
});

describe('another user', () => {
	it('starts afresh: the clock, the photo and the hold of the last user carry nothing over', async () => {
		const { v } = viewer({ '5': [story('1')], '3': [story('9')] });
		await v.load('5');
		v.photoLoaded();
		await advance(3500);
		await v.load('3');
		expect(v.photoReady).toBe(false);
		// The second user's photo is slow: nothing moves until it has loaded.
		await advance(4000);
		expect(v.finished).toBe(false);
		v.photoLoaded();
		await advance(PHOTO_MS - 100);
		expect(v.finished).toBe(false);
		await advance(200);
		expect(v.finished).toBe(true);
	});
});

describe('a load afresh', () => {
	it('forgets what an earlier load found gone, and goes by the new list', async () => {
		const { v } = viewer({ '5': [[story('1')], [], [story('1')]] });
		await v.load('5');
		v.photoFailedToLoad();
		await vi.advanceTimersByTimeAsync(0);
		expect(v.removed).toBe(true);
		await v.load('5');
		expect(v.removed).toBe(false);
		expect(v.expired).toBe(false);
	});
});

describe('another user after a pause', () => {
	it('starts running: a pause on the last user does not carry over', async () => {
		const { v } = viewer({ '5': [story('1')], '3': [story('9')] });
		await v.load('5');
		v.togglePause();
		await v.load('3');
		expect(v.paused).toBe(false);
		v.photoLoaded();
		await advance(PHOTO_MS + 100);
		expect(v.finished).toBe(true);
	});

	it('starts running after a video the browser refused to play', async () => {
		const { v } = viewer({ '5': [story('1')], '3': [story('9')] });
		await v.load('5');
		// The page pauses the stories while a refused video waits for its Play button.
		v.setPaused(true);
		await v.load('3');
		expect(v.paused).toBe(false);
	});
});

describe('expiry', () => {
	const soon = (id: string) => story(id, { expires_at: new Date(SERVER + 60_000).toISOString() });
	const flush = () => vi.advanceTimersByTimeAsync(0);

	it('is never decided by the client clock: a day ahead, Next, Previous and Watch again expire nothing', async () => {
		// The device clock plays no part: the viewer never reads it.
		vi.setSystemTime(SERVER + 25 * HOUR);
		const { v, fetch } = viewer({ '5': [story('1'), story('2'), story('3')] });
		await v.load('5');
		expect(v.expired).toBe(false);
		v.show(1);
		v.show(2);
		expect(v.expired).toBe(false);
		v.show(1);
		expect(v.expired).toBe(false);
		expect(v.show(3)).toBe('end');
		v.show(0);
		expect(v.expired).toBe(false);
		await advance(10_000);
		expect(fetch).toHaveBeenCalledTimes(1);
	});

	it('asks the server once, by one timer, when the story on screen has lived its time, paused or not', async () => {
		const { v, fetch } = viewer({ '5': [[soon('1'), story('2')], [story('2')]] });
		await v.load('5');
		v.togglePause();
		await advance(59_000);
		expect(fetch).toHaveBeenCalledTimes(1);
		await advance(2000);
		expect(fetch).toHaveBeenCalledTimes(2);
		expect(v.expired).toBe(true);
		await advance(60_000);
		expect(fetch).toHaveBeenCalledTimes(2);
	});

	it('drops the timer of a story that left the screen', async () => {
		const { v, fetch } = viewer({ '5': [soon('1'), story('2')] });
		await v.load('5');
		v.show(1);
		await advance(61_000);
		expect(fetch).toHaveBeenCalledTimes(1);
	});

	it('stays live when the server still lists it after its time, or cannot be asked', async () => {
		const { v } = viewer({ '5': [soon('1')] });
		await v.load('5');
		await advance(61_000);
		expect(v.expired).toBe(false);

		const failing = new StoryViewer({
			fetch: vi
				.fn()
				.mockResolvedValueOnce({ stories: [soon('1')], serverNow: SERVER })
				.mockRejectedValue(new TypeError('Failed to fetch')),
			now: () => mono
		});
		await failing.load('5');
		await advance(61_000);
		expect(failing.expired).toBe(false);
		expect(failing.removed).toBe(false);
	});

	it('has no time rule when the answer carries no readable Date', async () => {
		dated = false;
		const { v, fetch } = viewer({ '5': [[soon('1')], []] });
		await v.load('5');
		await advance(61_000);
		expect(fetch).toHaveBeenCalledTimes(1);
		expect(v.expired).toBe(false);
	});

	it('with no readable Date, lets a media failure ask, and cannot call a dropped story expired', async () => {
		dated = false;
		const { v, fetch } = viewer({ '5': [[soon('1')], []] });
		await v.load('5');
		mono += 61_000;
		v.photoFailedToLoad();
		await flush();
		expect(fetch).toHaveBeenCalledTimes(2);
		expect(v.expired).toBe(false);
		expect(v.removed).toBe(true);
	});

	it('with a clock a day behind, a photo of a story that really expired says so once the server no longer lists it', async () => {
		vi.setSystemTime(SERVER - 25 * HOUR);
		const { v } = viewer({ '5': [[soon('1')], []] });
		await v.load('5');
		mono += 61_000;
		v.photoFailedToLoad();
		await flush();
		expect(v.expired).toBe(true);
		expect(v.removed).toBe(false);
	});

	it('says a story the server dropped before its time is no longer available, not expired', async () => {
		const { v } = viewer({ '5': [[story('1')], []] });
		await v.load('5');
		v.photoFailedToLoad();
		await flush();
		expect(v.removed).toBe(true);
		expect(v.expired).toBe(false);
	});

	it('never lets an older answer overwrite a newer one', async () => {
		const answers: ((stories: PostView[]) => void)[] = [];
		const fetch = vi
			.fn()
			.mockResolvedValueOnce({ stories: [story('1')], serverNow: SERVER })
			.mockImplementation(
				() => new Promise((done) => answers.push((stories) => done({ stories, serverNow: SERVER })))
			);
		const v = new StoryViewer({ fetch, now: () => mono });
		await v.load('5');
		v.photoFailedToLoad();
		v.videoFailed();
		answers[1]([story('1')]);
		await flush();
		answers[0]([]);
		await flush();
		expect(v.removed).toBe(false);
		expect(v.expired).toBe(false);
	});

	it('a photo that fails while its story is still listed is a failed photo, not an expired story', async () => {
		const { v } = viewer({ '5': [story('1')] });
		await v.load('5');
		v.photoFailedToLoad();
		await flush();
		expect(v.expired).toBe(false);
		expect(v.removed).toBe(false);
		expect(v.photoFailed).toBe(true);
	});

	it('counts a story expired within the second of the Date header, which has one second resolution', async () => {
		const end = SERVER + 60_400;
		const fetch = vi
			.fn()
			.mockResolvedValueOnce({
				stories: [story('1', { expires_at: new Date(end).toISOString() })],
				serverNow: SERVER
			})
			// The header reads the whole second: 60.4 s on is written as 60 s.
			.mockResolvedValue({ stories: [], serverNow: SERVER + 60_000 });
		const v = new StoryViewer({ fetch, now: () => mono });
		await v.load('5');
		await advance(60_400);
		expect(fetch).toHaveBeenCalledTimes(2);
		expect(v.expired).toBe(true);
		expect(v.removed).toBe(false);
	});

	it('runs the first answer time on when a fresh answer carries no readable Date', async () => {
		const fetch = vi
			.fn()
			.mockResolvedValueOnce({ stories: [soon('1')], serverNow: SERVER })
			.mockResolvedValue({ stories: [], serverNow: null });
		const v = new StoryViewer({ fetch, now: () => mono });
		await v.load('5');
		await advance(61_000);
		expect(fetch).toHaveBeenCalledTimes(2);
		expect(v.expired).toBe(true);
	});

	it('asks nothing more on the end screen', async () => {
		const { v, fetch } = viewer({ '5': [soon('1')] });
		await v.load('5');
		expect(v.show(1)).toBe('end');
		await advance(61_000);
		expect(fetch).toHaveBeenCalledTimes(1);
	});

	it('drops the timer of the last user on a change of user, and every timer when left', async () => {
		const { v, fetch } = viewer({ '5': [soon('1')], '3': [story('9')] });
		await v.load('5');
		await v.load('3');
		await advance(61_000);
		expect(fetch.mock.calls.map((c) => c[0])).toEqual(['5', '3']);

		const left = viewer({ '5': [soon('1')] });
		await left.v.load('5');
		left.v.destroy();
		await advance(61_000);
		expect(left.fetch).toHaveBeenCalledOnce();
	});

	it('drops the last timer when the same user loads afresh, so the story keeps its own timer', async () => {
		// The old timer must not fire while the new list is on its way: it would count the story
		// as asked about, and the fresh load would set it no timer.
		let answer: (a: { stories: PostView[]; serverNow: number }) => void = () => undefined;
		const fetch = vi
			.fn()
			.mockResolvedValueOnce({ stories: [soon('1')], serverNow: SERVER })
			.mockImplementationOnce(() => new Promise((done) => (answer = done)))
			.mockResolvedValue({ stories: [], serverNow: SERVER + 90_000 });
		const v = new StoryViewer({ fetch, now: () => mono });
		await v.load('5');
		await advance(30_000);
		const again = v.load('5');
		await advance(31_000);
		answer({
			stories: [story('1', { expires_at: new Date(SERVER + 90_000).toISOString() })],
			serverNow: SERVER + 61_000
		});
		await again;
		await advance(30_000);
		expect(fetch).toHaveBeenCalledTimes(3);
		expect(v.expired).toBe(true);
	});

	it('gives the note the frame shows for a story gone from the list', async () => {
		const { v } = viewer({ '5': [[soon('1'), story('2')], [story('2')], []] });
		await v.load('5');
		expect(v.note).toBeNull();
		await advance(61_000);
		expect(v.note).toBe(STORY_EXPIRED);
		expect(STORY_EXPIRED).toBe('This story has expired. Use Next to go on.');
		v.show(1);
		v.photoFailedToLoad();
		await flush();
		expect(v.note).toBe(STORY_REMOVED);
		expect(STORY_REMOVED).toBe('This story is no longer available. Use Next to go on.');
	});

	it('is said for a video that fails after its story expired', async () => {
		const video = soon('1');
		video.media[0] = {
			...video.media[0],
			kind: 'video',
			hls: 'https://media.example.org/m/v/1/master.m3u8'
		};
		const { v } = viewer({ '5': [[video], []] });
		await v.load('5');
		expect(v.expired).toBe(false);
		mono += 61_000;
		v.videoFailed();
		await flush();
		expect(v.expired).toBe(true);
	});
});
