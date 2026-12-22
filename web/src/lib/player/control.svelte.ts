// One video's stream: attached when it is to play, released back to its poster, failed in words.
// VideoPlayer.svelte draws it; this holds what happens and when, so it can be tested without a
// browser.
import { ATTACH_TIMEOUT_MS, STALL_MS, type Phase } from './lifecycle.ts';
import { readerChose, startMuted } from './sound.ts';

export type Video = {
	currentTime: number;
	readonly readyState: number;
	muted: boolean;
	readonly paused: boolean;
	play(): Promise<void>;
	pause(): void;
};

type Deps = {
	// The element now on screen: a release puts a new one in place (element).
	video: () => Video | undefined;
	url: () => string | null;
	attach: (video: Video, url: string) => Promise<() => void>;
	unsupported: (error: unknown) => boolean;
	// Whether the element is the document's picture in picture or full screen element: such a
	// video is the reader's to stop, so the parent's window neither pauses nor releases it.
	pinned?: () => boolean;
	// Checked again once the stream is attached: whether the video may still start by itself.
	startsNow?: () => boolean;
	// Set where the parent owns the sound.
	muted?: () => boolean | undefined;
	onsoundrefused?: () => void;
	// Told when the browser refused to play at all and the video is back on its poster.
	onrefused?: () => void;
	onfailed?: () => void;
};

function notAllowed(e: unknown): boolean {
	return e instanceof DOMException && e.name === 'NotAllowedError';
}

// HTMLMediaElement.HAVE_CURRENT_DATA, which node does not define.
const HAVE_CURRENT_DATA = 2;
const WATCH_TICK_MS = 1000;

export class PlayerControl {
	phase: Phase = $state('poster');
	stalled = $state(false);
	// Once the reader has started this video, reduced motion no longer holds it back.
	started = $state(false);
	// A new element after each release: the old one, and its decoder, are dropped whole.
	element = $state(0);

	private deps: Deps;
	private detach: (() => void) | null = null;
	private gone = false;
	// Raised by every release: an attach that resolves under an older token is stale.
	private token = 0;
	private firstFrameTimer: ReturnType<typeof setTimeout> | undefined;
	// The progress watch: where the time last moved to, and for how many ticks it has not since.
	private watch: ReturnType<typeof setInterval> | undefined;
	private mark = 0;
	private still = 0;
	// Where Try again resumes: the time the stream was at.
	private resumeAt = 0;
	// What the player last set muted to: a change to anything else is the reader's.
	private expectedMuted = true;

	constructor(deps: Deps) {
		this.deps = deps;
	}

	setMuted(value: boolean): void {
		const v = this.deps.video();
		if (!v) return;
		this.expectedMuted = value;
		v.muted = value;
	}

	// The element's volumechange.
	volumeChanged(): void {
		const v = this.deps.video();
		if (!v) return;
		readerChose(v.muted, this.expectedMuted);
		this.expectedMuted = v.muted;
	}

	private letGo(): void {
		clearInterval(this.watch);
		this.watch = undefined;
		clearTimeout(this.firstFrameTimer);
		this.firstFrameTimer = undefined;
		this.stalled = false;
		this.detach?.();
		this.detach = null;
	}

	fail(): void {
		this.letGo();
		this.phase = 'failed';
		this.deps.onfailed?.();
	}

	private async attach(): Promise<boolean> {
		const v = this.deps.video();
		if (!v || this.phase === 'attaching' || this.phase === 'failed' || this.phase === 'unsupported')
			return false;
		if (this.phase === 'playing') return true;
		const url = this.deps.url();
		if (!url) {
			this.phase = 'failed';
			return false;
		}
		this.phase = 'attaching';
		const token = this.token;
		try {
			const cleanup = await this.deps.attach(v, url);
			if (this.gone || token !== this.token) {
				cleanup();
				return false;
			}
			this.detach = cleanup;
			this.phase = 'playing';
			if (this.resumeAt > 0) v.currentTime = this.resumeAt;
			this.resumeAt = 0;
			return true;
		} catch (e) {
			if (this.gone || token !== this.token) return false;
			this.phase = this.deps.unsupported(e) ? 'unsupported' : 'failed';
			return false;
		}
	}

	// No picture at all within the time: the playlist or its first segment never came. Armed only
	// once playback was asked for and the browser agreed (play() resolved), or once it waits for
	// data, so a play() the browser refused is never taken for a broken stream.
	private watchFirstFrame(): void {
		if (this.firstFrameTimer !== undefined) return;
		this.firstFrameTimer = setTimeout(() => {
			const now = this.deps.video();
			if (this.phase === 'playing' && now && now.readyState < HAVE_CURRENT_DATA) this.fail();
		}, ATTACH_TIMEOUT_MS);
	}

	// play() refused without a gesture (a power saving mode, a policy): back on the poster with
	// its Play button, which the reader's press then starts.
	private refused(): void {
		this.release();
		this.deps.onrefused?.();
	}

	// Back on the poster, the stream let go; a failure stays as it is.
	release(): void {
		if (this.phase !== 'attaching' && this.phase !== 'playing') return;
		if (this.deps.pinned?.()) return;
		this.token++;
		this.deps.video()?.pause();
		this.letGo();
		this.phase = 'poster';
		this.element++;
	}

	async play(byItself: boolean): Promise<void> {
		if (!(await this.attach())) return;
		const v = this.deps.video();
		if (!v) return;
		// The reader may have moved on while the stream was attached.
		if (byItself && this.deps.startsNow && !this.deps.startsNow()) return;
		if (!byItself) this.started = true;
		const muted = this.deps.muted?.();
		if (muted !== undefined) this.setMuted(muted);
		else if (byItself) this.setMuted(startMuted());
		const token = this.token;
		try {
			await v.play();
		} catch (e) {
			if (!notAllowed(e) || token !== this.token) return;
			if (v.muted) return this.refused();
			// Sound refused without a gesture: start muted, the sound control showing it.
			this.setMuted(true);
			this.deps.onsoundrefused?.();
			try {
				await v.play();
			} catch (again) {
				if (notAllowed(again) && token === this.token) this.refused();
				return;
			}
		}
		if (token === this.token && this.phase === 'playing') {
			this.watchFirstFrame();
			this.watchProgress();
		}
	}

	pause(): void {
		if (this.deps.pinned?.()) return;
		this.deps.video()?.pause();
	}

	// The element left picture in picture or full screen: what the window asks now applies.
	unpinned(now: { kept: boolean; wanted: boolean }): void {
		if (!now.kept) this.release();
		else if (!now.wanted) this.pause();
	}

	// Try again, after a failure or a stall: the stream is loaded again and resumes where it was.
	retry(): void {
		this.resumeAt = this.deps.video()?.currentTime ?? 0;
		this.token++;
		this.letGo();
		this.phase = 'poster';
		void this.play(false);
	}

	// Playback that should be moving and has not moved for STALL_MS says so, on every player:
	// counted from a play() that resolved, or from a waiting or stalled event, by the element's
	// time alone, since a native player may report enough data and fire neither event.
	private watchProgress(): void {
		if (this.watch !== undefined) return;
		this.mark = this.deps.video()?.currentTime ?? 0;
		this.still = 0;
		this.watch = setInterval(() => this.tick(), WATCH_TICK_MS);
	}

	private tick(): void {
		const v = this.deps.video();
		if (!v || this.phase !== 'playing') return;
		if (v.paused || Math.abs(v.currentTime - this.mark) > 0.25) {
			this.mark = v.currentTime;
			this.still = 0;
			this.stalled = false;
			return;
		}
		this.still++;
		if (this.still * WATCH_TICK_MS >= STALL_MS) this.stalled = true;
	}

	// The element's waiting or stalled event.
	waiting(): void {
		if (this.phase !== 'playing') return;
		this.watchFirstFrame();
		this.watchProgress();
	}

	// The element's error: a stream that was playing has failed.
	errored(): void {
		if (this.phase === 'playing') this.fail();
	}

	destroy(): void {
		this.gone = true;
		this.token++;
		this.letGo();
	}
}
