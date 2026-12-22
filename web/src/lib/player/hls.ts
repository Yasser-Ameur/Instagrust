// Plays an HLS stream in a video element (DESIGN 4.9.6). Where the element plays HLS itself the
// playlist is its source and the browser picks the variants. Elsewhere hls.js, loaded only then,
// starts at the rung of DESIGN 4.9.4 for the element's surface (`data-surface="reels"` starts at
// 480, any other at 360) and caps at 480 on screens narrower than 600 CSS pixels.
//
// hls.js runs without its worker: the content security policy allows scripts from the app's own
// origin only, and the worker would be built from a blob URL (DESIGN 4.6). Its fatal errors are
// tried once more (a network error reloads, a media error recovers), and a second one ends the
// stream and fires `error` on the element, as a native player's failure does (fatalAction).
import { choosePlayer, playerEnv } from './choice.ts';
import { levelPlan } from './rungs.ts';

// An absolute http or https URL from the server, or null. The same rule as #lib/safe-url.ts, kept
// here so the player does not pull that module into a chunk of its own on every route.
export function mediaUrl(value: string | null | undefined): string | null {
	if (!value) return null;
	try {
		const url = new URL(value);
		return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
	} catch {
		return null;
	}
}

export class PlaybackUnsupported extends Error {
	constructor() {
		super('this browser cannot play HLS');
		this.name = 'PlaybackUnsupported';
	}
}

export type Surface = 'reels' | 'feed';

export function surfaceOf(video: HTMLVideoElement): Surface {
	return video.dataset.surface === 'reels' ? 'reels' : 'feed';
}

// hls.js settings per surface. A reel is swiped past within seconds, so it buffers only 8 s
// ahead; a feed video, watched where it is, 20 s. Both keep 10 s behind the play head, so a
// long video does not hold all it played.
export function hlsConfig(surface: Surface) {
	return {
		enableWorker: false,
		autoStartLoad: false,
		maxBufferLength: surface === 'reels' ? 8 : 20,
		// hls.js otherwise lets a low bitrate stretch the buffer up to 60 MB of video.
		maxMaxBufferLength: surface === 'reels' ? 8 : 20,
		backBufferLength: 10
	};
}

export type Retried = { network: boolean; media: boolean };

// What a fatal hls.js error leads to. A playlist that cannot be loaded or read fails at once
// (hls.js has already applied its own retries); a segment's network error is tried once more and
// a media error recovered once; anything else, or a second time, fails.
export function fatalAction(
	type: string,
	details: string,
	retried: Retried
): 'fail' | 'reload' | 'recover' {
	if (type === 'networkError') {
		if (/^(manifest|level)/.test(details)) return 'fail';
		return retried.network ? 'fail' : 'reload';
	}
	if (type === 'mediaError') return retried.media ? 'fail' : 'recover';
	return 'fail';
}

export async function attachHls(video: HTMLVideoElement, url: string): Promise<() => void> {
	const choice = choosePlayer(
		playerEnv(video, navigator.userAgent, globalThis as Parameters<typeof playerEnv>[2])
	);
	if (choice === 'none') throw new PlaybackUnsupported();
	if (choice === 'native') {
		video.src = url;
		return () => {
			video.removeAttribute('src');
			video.load();
		};
	}

	const { default: Hls } = await import('hls.js/light');
	const surface = surfaceOf(video);
	const hls = new Hls(hlsConfig(surface));
	let retried: Retried = { network: false, media: false };
	// Destroyed once: a fatal error destroys it, and the player then lets go of it as well.
	let destroyed = false;
	const destroy = () => {
		if (destroyed) return;
		destroyed = true;
		hls.destroy();
	};
	hls.on(Hls.Events.MANIFEST_PARSED, () => {
		const { start, cap } = levelPlan(hls.levels, surface, window.innerWidth);
		hls.autoLevelCapping = cap;
		if (start >= 0) hls.startLevel = start;
		hls.startLoad();
	});
	hls.on(Hls.Events.FRAG_BUFFERED, () => {
		retried = { network: false, media: false };
	});
	hls.on(Hls.Events.ERROR, (_event, data) => {
		if (!data.fatal) return;
		const action = fatalAction(data.type, data.details, retried);
		if (action === 'reload') {
			retried.network = true;
			hls.startLoad();
		} else if (action === 'recover') {
			retried.media = true;
			hls.recoverMediaError();
		} else {
			destroy();
			video.dispatchEvent(new Event('error'));
		}
	});
	hls.loadSource(url);
	hls.attachMedia(video);
	return destroy;
}
