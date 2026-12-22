// What the client checks of a video before it uploads it: its length and, for a reel, its shape,
// with the words of the server's failure codes (DESIGN 4.9.4). The server checks both again.
//
// The file is read first. A recording whose file cannot say (a WebM from MediaRecorder has no
// duration, and a browser may not read its size) is measured by the recorder's own elapsed time
// and the camera track's settings instead, so no path skips both checks.
import type { PostKind } from './purpose.ts';

// Room, in seconds, over the server's limit (media.max_video_duration_ms, from GET /meta) for a
// container's rounding. It is the server's own slack (`CUT_SLACK_MS` in crates/sn-media), so a file
// the client takes is one the server takes, and one the client refuses is one the server refuses.
export const ROUNDING_S = 1;

// What the file says of itself, or null when the browser could not read it.
export type FileShape = { seconds: number; width: number; height: number } | null;
// What the recorder and the camera said while recording.
export type RecordedShape = { ms: number; width?: number; height?: number };

export function videoProblem(
	kind: PostKind,
	shape: FileShape,
	recorded?: RecordedShape,
	// The published limit; with none the length is left to the server.
	limitMs?: number | null
): 'too_long' | 'not_vertical' | null {
	const seconds =
		shape && Number.isFinite(shape.seconds) ? shape.seconds : recorded ? recorded.ms / 1000 : null;
	if (seconds !== null && typeof limitMs === 'number' && seconds > limitMs / 1000 + ROUNDING_S)
		return 'too_long';
	if (kind !== 'reel') return null;
	const [w, h] =
		shape && shape.width > 0 && shape.height > 0
			? [shape.width, shape.height]
			: [recorded?.width ?? 0, recorded?.height ?? 0];
	return w > 0 && h > 0 && w >= h ? 'not_vertical' : null;
}
