// The recording type is probed at run time and the type the recorder actually chose is read back
// (DESIGN 4.9.6, research v3 section 3): the specification sets no list a browser must record.
import { describe, expect, it } from 'vitest';
import { RECORDER_TYPES, probeRecorderType, recordedType, uploadTypeOf } from './recorder.ts';

describe('probeRecorderType', () => {
	it('is null where the browser has no MediaRecorder', () => {
		expect(probeRecorderType(undefined)).toBeNull();
		expect(probeRecorderType({})).toBeNull();
	});

	it('takes the first type of the list the recorder says it supports', () => {
		const asked: string[] = [];
		const webmOnly = {
			isTypeSupported: (t: string) => {
				asked.push(t);
				return t.startsWith('video/webm');
			}
		};
		expect(probeRecorderType(webmOnly)).toBe('video/webm;codecs=vp9,opus');
		// MP4 is asked first, so a browser that records both sends MP4.
		expect(asked[0]).toBe(RECORDER_TYPES[0]);
		expect(probeRecorderType({ isTypeSupported: () => true })).toBe(RECORDER_TYPES[0]);
		expect(RECORDER_TYPES[0].startsWith('video/mp4')).toBe(true);
	});

	it('leaves the choice to the recorder when it claims none of the list, or the probe throws', () => {
		expect(probeRecorderType({ isTypeSupported: () => false })).toBe('');
		expect(
			probeRecorderType({
				isTypeSupported: () => {
					throw new Error('not here');
				}
			})
		).toBe('');
		// A recorder without the probe at all is asked for nothing in particular.
		expect(probeRecorderType({ isTypeSupported: undefined })).toBe('');
	});
});

describe('recordedType', () => {
	it('reads back the type the recorder chose, not the one asked for', () => {
		expect(recordedType('video/mp4', 'video/webm;codecs=vp8,opus', 'video/mp4')).toBe(
			'video/webm;codecs=vp8,opus'
		);
		// Before the first chunk some recorders still report an empty type: the data's own type
		// comes next, and the request last.
		expect(recordedType('video/mp4', '', 'video/webm')).toBe('video/webm');
		expect(recordedType('video/mp4', '', '')).toBe('video/mp4');
		expect(recordedType('', '', '')).toBe('');
	});
});

describe('uploadTypeOf', () => {
	it('declares the container the upload route accepts, without the codec parameters', () => {
		expect(uploadTypeOf('video/webm;codecs=vp8,opus')).toBe('video/webm');
		expect(uploadTypeOf('video/mp4; codecs="avc1.42E01F, mp4a.40.2"')).toBe('video/mp4');
		expect(uploadTypeOf('VIDEO/MP4')).toBe('video/mp4');
		expect(uploadTypeOf('video/quicktime')).toBe('video/quicktime');
	});

	it('declares Matroska as WebM, which the server reads with the same demuxer', () => {
		expect(uploadTypeOf('video/x-matroska;codecs=avc1,opus')).toBe('video/webm');
	});

	it('refuses what is no video container the server takes', () => {
		expect(uploadTypeOf('audio/webm;codecs=opus')).toBeNull();
		expect(uploadTypeOf('video/ogg')).toBeNull();
		expect(uploadTypeOf('')).toBeNull();
	});
});
