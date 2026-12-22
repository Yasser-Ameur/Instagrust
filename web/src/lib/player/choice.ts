// Which player plays an HLS stream (DESIGN 4.9.6): the browser's own where the video element says
// it can play HLS (Safari, Chrome from 142), hls.js over Media Source Extensions elsewhere
// (Firefox, Edge), and on an iPhone native HLS only, never Media Source Extensions (research v3
// section 1 item 4).

export type PlayerChoice = 'native' | 'hls.js' | 'none';
export type PlayerEnv = { canPlayHls: string; iphone: boolean; mse: boolean };

export const HLS_TYPE = 'application/vnd.apple.mpegurl';
// The codecs of the lowest rung: H.264 and AAC (DESIGN 4.9.4).
const MSE_TYPE = 'video/mp4; codecs="avc1.4d401e,mp4a.40.2"';

export function choosePlayer(env: PlayerEnv): PlayerChoice {
	if (env.canPlayHls !== '') return 'native';
	if (env.iphone) return 'none';
	return env.mse ? 'hls.js' : 'none';
}

export function isIPhone(userAgent: string): boolean {
	return /\b(iPhone|iPod)\b/.test(userAgent);
}

type MediaSourceLike = { isTypeSupported?: (type: string) => boolean };

export function playerEnv(
	video: { canPlayType: (type: string) => string },
	userAgent: string,
	scope: { MediaSource?: MediaSourceLike; ManagedMediaSource?: MediaSourceLike }
): PlayerEnv {
	const source = scope.MediaSource ?? scope.ManagedMediaSource;
	let mse = false;
	try {
		mse = typeof source?.isTypeSupported === 'function' && source.isTypeSupported(MSE_TYPE);
	} catch {
		mse = false;
	}
	return { canPlayHls: video.canPlayType(HLS_TYPE), iphone: isIPhone(userAgent), mse };
}
