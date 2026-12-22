// The checks a video passes before upload: its length and, for a reel, its shape, read from the
// file when the file can say and from the recorder and the camera when it cannot (a WebM from
// MediaRecorder has no duration), so no path skips both.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { ROUNDING_S, videoProblem } from './video_checks.ts';

const file = { seconds: 30, width: 720, height: 1280 };

describe('videoProblem', () => {
	it('refuses a file over the published length and a second, and takes one at that', () => {
		expect(ROUNDING_S).toBe(1);
		expect(videoProblem('video', { ...file, seconds: 61.001 }, undefined, 60_000)).toBe('too_long');
		expect(videoProblem('video', { ...file, seconds: 61 }, undefined, 60_000)).toBeNull();
		expect(videoProblem('video', { ...file, seconds: 60.5 }, undefined, 60_000)).toBeNull();
	});

	it('is no more lenient than the server, whose slack is read from its code', () => {
		const server = readFileSync(
			new URL('../../../../crates/sn-media/src/video.rs', import.meta.url),
			'utf8'
		);
		const slack = /pub const CUT_SLACK_MS: u32 = (\d+);/.exec(server)?.[1];
		expect(Number(slack) / 1000).toBeGreaterThanOrEqual(ROUNDING_S);
	});

	it('refuses a reel that is not taller than wide, and only a reel', () => {
		expect(videoProblem('reel', { ...file, width: 1280, height: 720 })).toBe('not_vertical');
		expect(videoProblem('reel', { ...file, width: 720, height: 720 })).toBe('not_vertical');
		expect(videoProblem('reel', file)).toBeNull();
		expect(videoProblem('video', { ...file, width: 1280, height: 720 })).toBeNull();
		expect(videoProblem('story', { ...file, width: 1280, height: 720 })).toBeNull();
	});

	it('takes the recorder time when the file has no finite duration', () => {
		const webm = { seconds: Infinity, width: 720, height: 1280 };
		expect(videoProblem('video', webm, { ms: 61_001 }, 60_000)).toBe('too_long');
		expect(videoProblem('video', webm, { ms: 59_000 }, 60_000)).toBeNull();
		expect(videoProblem('video', { ...webm, seconds: NaN }, { ms: 61_001 }, 60_000)).toBe(
			'too_long'
		);
	});

	it('takes the camera track size when the file has none', () => {
		const unread = { seconds: Infinity, width: 0, height: 0 };
		expect(videoProblem('reel', unread, { ms: 5000, width: 1280, height: 720 })).toBe(
			'not_vertical'
		);
		expect(videoProblem('reel', unread, { ms: 5000, width: 720, height: 1280 })).toBeNull();
		expect(videoProblem('reel', null, { ms: 5000, width: 1920, height: 1080 })).toBe(
			'not_vertical'
		);
	});

	it('leaves a file it cannot read, with no recording, to the server', () => {
		expect(videoProblem('reel', null)).toBeNull();
		expect(videoProblem('video', { seconds: Infinity, width: 0, height: 0 })).toBeNull();
	});
});
