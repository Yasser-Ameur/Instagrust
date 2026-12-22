// A recording too short to hold audio says so in voice terms, not "That file is empty."
import { describe, expect, it } from 'vitest';
import { AttachmentError } from './attachments.ts';
import { attachFailure } from './attachment_send.ts';
import { deliverVoice } from './voice.ts';
import { ATTACH } from './words.ts';

describe('a recording with no audio', () => {
	it('says it was too short, in the words of a recording', () => {
		expect(ATTACH.voiceTooShort).toBe(
			'That recording was too short. Hold on a little longer and try again.'
		);
		expect(attachFailure(new AttachmentError('empty', true))).toBe(ATTACH.voiceTooShort);
	});
	it('still calls an empty file an empty file', () => {
		expect(attachFailure(new AttachmentError('empty'))).toBe(ATTACH.empty);
	});
	it('is not kept: there is nothing in it to send again', async () => {
		let called = false;
		const out = await deliverVoice(
			{ blob: new Blob([]), mime: 'audio/mp4', durationMs: 40 },
			async () => {
				called = true;
				return 'done';
			}
		);
		expect(out).toEqual({ kept: false, problem: ATTACH.voiceTooShort });
		expect(called).toBe(false);
	});
});
