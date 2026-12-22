// One user's stories, one at a time: which story shows, when a photo's five seconds run, holds and
// taps, and whether the story on screen has expired. The page draws it; this holds what happens
// and when, so it can be tested without a browser.
//
// Only the server decides that a story is gone: the client clock is never read. A story is gone
// when a fresh list of its user's stories no longer holds it, and it has expired when its
// expires_at has also passed by the server's time; otherwise it was taken down. That list is
// asked for when the story's photo or video fails, and once, by one timer, when the story on
// screen has lived the time it had left at the answer by the server's Date header, counted on the
// monotonic clock; with no readable Date there is no time rule. A removed story whose media still
// plays is found by neither.
import { ApiFailure } from '#lib/api/client.ts';
import type { PostView } from '#lib/api/types.ts';
import { HOLD_MS, StoryClock, tapAction } from './story_clock.ts';

// A user's stories and the server's Date header on that answer, null when it cannot be read.
export type StoriesAnswer = { stories: PostView[]; serverNow: number | null };

type Deps = {
	fetch: (userId: string, signal: AbortSignal) => Promise<StoriesAnswer>;
	// A monotonic clock (performance.now).
	now: () => number;
};

export const STORY_EXPIRED = 'This story has expired. Use Next to go on.';
export const STORY_REMOVED = 'This story is no longer available. Use Next to go on.';
// The Date header has one second resolution: a story whose expires_at falls within the second it
// names has passed it.
const DATE_GRAIN = 1000;

export class StoryViewer {
	stories: PostView[] = $state.raw([]);
	loaded = $state(false);
	notFound = $state(false);
	failure: unknown = $state(null);
	current = $state(0);
	paused = $state(false);
	held = $state(false);
	finished = $state(false);
	// Whether the photo on screen has loaded, or failed to.
	photoReady = $state(false);
	photoFailed = $state(false);
	// Stories a fresh list no longer held, those of them past their expiry by the server's time,
	// and the stories that list was asked for by time.
	private gone: string[] = $state.raw([]);
	private lapsed: string[] = $state.raw([]);
	private askedByTime: string[] = [];
	// Each ask is numbered, so an older answer never overwrites a newer one.
	private asks = 0;
	private applied = 0;
	private expiryTimer: ReturnType<typeof setTimeout> | undefined;
	private userId = '';
	private serverNow: number | null = null;
	private answeredMono = 0;

	private deps: Deps;
	private clock = new StoryClock();
	private controller: AbortController | null = null;
	private timer: ReturnType<typeof setTimeout> | undefined;
	private holdTimer: ReturnType<typeof setTimeout> | undefined;
	private pressAt: number | null = null;

	constructor(deps: Deps) {
		this.deps = deps;
	}

	get story(): PostView | null {
		return this.stories[this.current] ?? null;
	}

	private get isGone(): boolean {
		const id = this.story?.id;
		return id !== undefined && this.gone.includes(id);
	}

	// What the frame says instead of a story the server no longer lists, or null.
	get note(): string | null {
		if (this.expired) return STORY_EXPIRED;
		return this.removed ? STORY_REMOVED : null;
	}

	get expired(): boolean {
		return this.isGone && this.lapsed.includes(this.story?.id ?? '');
	}

	// Gone from the list before its expiry by the server's time: taken down.
	get removed(): boolean {
		return this.isGone && !this.lapsed.includes(this.story?.id ?? '');
	}

	get stopped(): boolean {
		return this.paused || this.held;
	}

	// The photo's clock runs from the moment it has loaded, while nothing stops it.
	private get running(): boolean {
		return this.loaded && !this.stopped && !this.finished && !this.isGone && this.photoReady;
	}

	private schedule(): void {
		clearTimeout(this.timer);
		const now = this.deps.now();
		if (!this.running) {
			this.clock.pause(now);
			return;
		}
		this.clock.start(now);
		const at = this.current;
		this.timer = setTimeout(() => this.show(at + 1), this.clock.remaining(now));
	}

	// `at` is the story to start at, for a page loaded afresh (story_spot.ts); past the last story,
	// the last.
	async load(userId: string, at = 0): Promise<void> {
		this.controller?.abort();
		// Another user starts afresh: nothing of the last one's clock, photo, pause or hold carries
		// over.
		clearTimeout(this.timer);
		clearTimeout(this.holdTimer);
		clearTimeout(this.expiryTimer);
		this.clock.reset();
		this.pressAt = null;
		this.paused = false;
		this.held = false;
		this.photoReady = false;
		this.photoFailed = false;
		this.stories = [];
		this.gone = [];
		this.lapsed = [];
		this.askedByTime = [];
		this.userId = userId;
		this.loaded = false;
		this.notFound = false;
		this.failure = null;
		this.current = 0;
		this.finished = false;
		if (!/^[0-9]{1,20}$/.test(userId)) {
			this.notFound = true;
			return;
		}
		const c = (this.controller = new AbortController());
		try {
			const { stories, serverNow } = await this.deps.fetch(userId, c.signal);
			if (c.signal.aborted) return;
			this.answeredMono = this.deps.now();
			this.serverNow = serverNow;
			this.stories = stories;
			this.current = Math.max(0, Math.min(at, stories.length - 1));
			this.loaded = true;
			this.check();
		} catch (e) {
			if (c.signal.aborted) return;
			if (e instanceof ApiFailure && e.status === 404) this.notFound = true;
			else this.failure = e;
		}
	}

	// Shows the story at `index`, or the end past the last one. Says which, for the focus.
	show(index: number): 'end' | 'restart' | null {
		clearTimeout(this.timer);
		this.clock.reset();
		this.photoReady = false;
		this.photoFailed = false;
		if (index >= this.stories.length) {
			// The end screen shows no story, so none is asked about.
			clearTimeout(this.expiryTimer);
			this.finished = true;
			return 'end';
		}
		const restart = this.finished;
		this.finished = false;
		this.current = Math.max(0, index);
		this.check();
		return restart ? 'restart' : null;
	}

	photoLoaded(): void {
		this.photoReady = true;
		this.schedule();
	}

	// A photo or a video that failed: the likely cause once a story has expired, so the server is
	// asked whether it still lists the story.
	photoFailedToLoad(): void {
		this.photoFailed = true;
		void this.askServer();
	}

	videoFailed(): void {
		void this.askServer();
	}

	// Sets the one timer that asks the server once the story on screen has lived the time it had
	// left at the answer, paused or not.
	check(): void {
		this.schedule();
		clearTimeout(this.expiryTimer);
		const story = this.story;
		const end = Date.parse(story?.expires_at ?? '');
		if (!story || this.serverNow === null || Number.isNaN(end)) return;
		if (this.askedByTime.includes(story.id)) return;
		const left = end - this.serverNow - (this.deps.now() - this.answeredMono);
		this.expiryTimer = setTimeout(
			() => {
				this.askedByTime.push(story.id);
				void this.askServer();
			},
			Math.max(0, left)
		);
	}

	// The server's time now: from the answer's Date header, else run on from the first one.
	private serverTime(answered: number | null): number | null {
		if (answered !== null) return answered;
		return this.serverNow === null ? null : this.serverNow + this.deps.now() - this.answeredMono;
	}

	// A fresh list of the user's stories: those it no longer holds are gone, expired when their
	// expires_at has passed by the server's time. An answer that does not come changes nothing.
	private async askServer(): Promise<void> {
		const c = this.controller;
		if (!c || !this.loaded) return;
		const n = ++this.asks;
		try {
			const answer = await this.deps.fetch(this.userId, c.signal);
			if (c.signal.aborted || n < this.applied) return;
			this.applied = n;
			const listed = answer.stories.map((s) => s.id);
			const gone = this.stories.filter((s) => !listed.includes(s.id));
			const now = this.serverTime(answer.serverNow);
			this.gone = gone.map((s) => s.id);
			this.lapsed = gone
				.filter((s) => now !== null && Date.parse(s.expires_at ?? '') <= now + DATE_GRAIN)
				.map((s) => s.id);
			this.schedule();
		} catch {
			// Not asked, so nothing is known: the story stays as it is.
		}
	}

	togglePause(): void {
		this.paused = !this.paused;
		this.schedule();
	}

	setPaused(value: boolean): void {
		this.paused = value;
		this.schedule();
	}

	// A press on the story: held a quarter second, it pauses until let go; shorter, it is a tap.
	press(x: number): void {
		this.pressAt = x;
		clearTimeout(this.holdTimer);
		this.holdTimer = setTimeout(() => {
			this.held = true;
			this.schedule();
		}, HOLD_MS);
	}

	// The press ends: `tap` for a pointerup, false for a cancel or a lost capture. A tap counts
	// where it was pressed, `box` being the story's place on the page.
	letGo(tap: boolean, box = { left: 0, width: 0 }, rtl = false): void {
		clearTimeout(this.holdTimer);
		const pressed = this.pressAt;
		this.pressAt = null;
		if (this.held) {
			this.held = false;
			this.schedule();
			return;
		}
		if (pressed === null || !tap) return;
		const step = tapAction(pressed - box.left, box.width, rtl);
		this.show(this.current + (step === 'next' ? 1 : -1));
	}

	destroy(): void {
		this.controller?.abort();
		clearTimeout(this.expiryTimer);
		clearTimeout(this.timer);
		clearTimeout(this.holdTimer);
	}
}
