// The words for a media failure code (DESIGN 4.2.6 FailCode, 4.9.3, 4.9.4); PRD section 6 says
// the author sees the code explained in words. A sentence names the kind of media that failed: a
// code only a video can get (a container, a stream, a duration) reads, for a photo, as a photo the
// server could not read.
import type { Meta } from '#lib/api/types.ts';
import { lengthWords, videoLimitMs } from '#lib/limits.ts';
import { keptMeta } from '#lib/meta.ts';

const SAME: Record<string, string> = {
	unsupported_format: 'The server could not read this type of file.',
	too_large: 'The file is too large.',
	corrupt: 'The file is damaged.',
	timeout: 'Processing took too long.',
	killed: 'Processing was stopped.',
	internal: 'Processing failed on the server.'
};
const PHOTO_UNREADABLE = 'The server could not read this photo.';
const PHOTO_FAILURE: Record<string, string> = {
	...SAME,
	too_many_pixels: 'The photo has too many pixels.',
	too_small: 'The photo is too small.',
	bad_container: PHOTO_UNREADABLE,
	too_long: PHOTO_UNREADABLE,
	not_vertical: PHOTO_UNREADABLE,
	no_video_stream: PHOTO_UNREADABLE,
	frame_rate_too_high: PHOTO_UNREADABLE
};
const VIDEO_FAILURE: Record<string, string> = {
	...SAME,
	bad_container: 'The server could not read this video file.',
	too_many_pixels: 'The video has too many pixels.',
	too_small: 'The video is too small to show.',
	not_vertical: 'A reel must be a vertical video.',
	no_video_stream: 'The file holds no video.',
	frame_rate_too_high: 'The video has too many frames per second to show.'
};

// The length the operator allows comes from GET /meta; without it the sentence names none.
function tooLong(meta: Meta | null): string {
	const ms = videoLimitMs(meta);
	return ms === null ? 'The video is too long.' : `The video is longer than ${lengthWords(ms)}.`;
}

export function mediaFailureMessage(
	code: string,
	kind: 'image' | 'video',
	meta: Meta | null = keptMeta()
): string {
	if (kind === 'video' && code === 'too_long') return tooLong(meta);
	return (kind === 'video' ? VIDEO_FAILURE : PHOTO_FAILURE)[code] ?? SAME.internal;
}
