// Chromium, Firefox and Safari record different containers. The recorder asks isTypeSupported in
// one fixed order (DECISIONS Revision 64) and takes the first yes; where none is supported it
// lets the browser choose; where there is no MediaRecorder it says so.
import { describe, expect, it } from 'vitest';
import { VOICE_MIMES, baseMime, pickVoiceMime } from './voice.ts';

const only =
	(...types: string[]) =>
	(t: string) =>
		types.includes(t);

describe('the voice container probe', () => {
	it('keeps its order in one list', () => {
		expect(VOICE_MIMES).toEqual([
			'audio/mp4;codecs=mp4a.40.2',
			'audio/mp4',
			'audio/webm;codecs=opus',
			'audio/webm',
			'audio/ogg;codecs=opus',
			'audio/ogg'
		]);
	});

	it.each([
		['Chromium', ['audio/webm;codecs=opus', 'audio/webm'], 'audio/webm;codecs=opus'],
		['a Chromium that records mp4', ['audio/mp4', 'audio/webm;codecs=opus'], 'audio/mp4'],
		[
			'Firefox',
			['audio/webm;codecs=opus', 'audio/webm', 'audio/ogg;codecs=opus', 'audio/ogg'],
			'audio/webm;codecs=opus'
		],
		['a Firefox that only ogg', ['audio/ogg;codecs=opus', 'audio/ogg'], 'audio/ogg;codecs=opus'],
		['Safari', ['audio/mp4', 'audio/mp4;codecs=mp4a.40.2'], 'audio/mp4;codecs=mp4a.40.2'],
		['an old Safari', ['audio/mp4'], 'audio/mp4']
	])('picks the first supported type in %s', (_name, supported, want) => {
		expect(pickVoiceMime(only(...supported))).toBe(want);
	});

	it('answers an empty string, the browser default, when none is listed', () => {
		expect(pickVoiceMime(only())).toBe('');
	});

	it('answers an empty string when isTypeSupported itself is missing', () => {
		expect(pickVoiceMime(undefined)).toBe('');
	});

	it('does not let a throwing probe end the search', () => {
		const probe = (t: string) => {
			if (t.startsWith('audio/mp4')) throw new TypeError('boom');
			return t === 'audio/ogg';
		};
		expect(pickVoiceMime(probe)).toBe('audio/ogg');
	});

	it('reduces a recorder type to its container for the message', () => {
		expect(baseMime('audio/webm;codecs=opus')).toBe('audio/webm');
		expect(baseMime('Audio/MP4; codecs=mp4a.40.2')).toBe('audio/mp4');
		expect(baseMime('')).toBe('application/octet-stream');
	});
});
