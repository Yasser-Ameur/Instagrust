import { describe, expect, it } from 'vitest';
import type { Meta } from '#lib/api/types.ts';
import { exportExpired } from '#lib/account/words.ts';
import { unconfirmed } from '#lib/auth/signup.ts';
import { recordingLabel, recordingLimitMs } from '#lib/capture/recorder.ts';
import { videoProblem } from '#lib/capture/video_checks.ts';
import { codeNeeded } from '#lib/identity/change.ts';
import { sessionIsYoung } from '#lib/identity/reset.ts';
import { mediaFailureMessage } from '#lib/media/failure_words.ts';
import { legalMeta } from '../../test/fixtures/legal_meta.ts';
import { hoursWords, lengthWords, minutesWords, videoLengthHint } from './limits.ts';

// The limits an operator sets, which GET /meta publishes, said in words and acted on by the
// client from the same figures. With none published the words name no figure and the client
// leaves the check to the server.

const withLimits = (limits: Partial<NonNullable<Meta['limits']>>, over: Partial<Meta> = {}) =>
	legalMeta({
		limits: {
			max_video_duration_ms: 60_000,
			signup_resume_minutes: 10,
			identity_reset_session_hours: 24,
			...limits
		},
		...over
	});

describe('a length of time in words', () => {
	it('uses seconds, whole minutes from two, and hours', () => {
		expect(lengthWords(60_000)).toBe('60 seconds');
		expect(lengthWords(1_000)).toBe('1 second');
		expect(lengthWords(90_000)).toBe('90 seconds');
		expect(lengthWords(90_500)).toBe('90.5 seconds');
		expect(lengthWords(120_000)).toBe('2 minutes');
		expect(lengthWords(600_000)).toBe('10 minutes');
		expect(minutesWords(1)).toBe('1 minute');
		expect(minutesWords(25)).toBe('25 minutes');
		expect(hoursWords(1)).toBe('1 hour');
		expect(hoursWords(72)).toBe('72 hours');
	});
});

describe('the video length', () => {
	it('is named in the failure from what the server published, and not named without it', () => {
		const at = (ms: number) =>
			mediaFailureMessage('too_long', 'video', withLimits({ max_video_duration_ms: ms }));
		expect(at(60_000)).toBe('The video is longer than 60 seconds.');
		expect(at(90_000)).toBe('The video is longer than 90 seconds.');
		expect(at(300_000)).toBe('The video is longer than 5 minutes.');
		expect(mediaFailureMessage('too_long', 'video', legalMeta({ limits: undefined }))).toBe(
			'The video is too long.'
		);
		expect(mediaFailureMessage('too_long', 'video', null)).toBe('The video is too long.');
		// A photo never gets it.
		expect(mediaFailureMessage('too_long', 'image', withLimits({}))).not.toMatch(/video|longer/);
	});

	it('stops a recording a second before the published length, and at 59 seconds at most', () => {
		expect(recordingLimitMs(60_000)).toBe(59_000);
		expect(recordingLimitMs(30_000)).toBe(29_000);
		expect(recordingLimitMs(120_000)).toBe(59_000);
		expect(recordingLimitMs(600_000)).toBe(59_000);
		// The smallest length the configuration takes still leaves a recording, under the limit.
		expect(recordingLimitMs(1_000)).toBe(500);
		expect(recordingLimitMs(1_500)).toBe(750);
		expect(recordingLimitMs(2_000)).toBe(1_000);
		expect(recordingLimitMs(3_000)).toBe(2_000);
		for (let limit = 1_000; limit <= 600_000; limit += 250) {
			const stop = recordingLimitMs(limit);
			expect(stop, `${limit}`).toBeLessThan(limit);
			expect(stop, `${limit}`).toBeGreaterThan(0);
		}
		expect(recordingLimitMs(null)).toBe(59_000);
		expect(recordingLimitMs(undefined)).toBe(59_000);
		expect(recordingLabel(12_300, recordingLimitMs(30_000))).toBe('Recording 0:12 of 0:29');
		expect(recordingLabel(42_400)).toBe('Recording 0:42 of 0:59');
	});

	it('refuses a video past the published length, with room for a container, and none when unknown', () => {
		const file = { seconds: 91.1, width: 720, height: 1280 };
		expect(videoProblem('video', file, undefined, 90_000)).toBe('too_long');
		expect(videoProblem('video', { ...file, seconds: 91 }, undefined, 90_000)).toBeNull();
		expect(videoProblem('video', { ...file, seconds: 60.6 }, undefined, 90_000)).toBeNull();
		expect(videoProblem('video', file, { ms: 100_000 }, 90_000)).toBe('too_long');
		expect(videoProblem('video', { ...file, seconds: Infinity }, { ms: 91_001 }, 90_000)).toBe(
			'too_long'
		);
		// Without a published length the server alone decides.
		expect(videoProblem('video', file)).toBeNull();
		expect(videoProblem('video', file, undefined, null)).toBeNull();
	});
});

describe('the sentence that says how long a video may be', () => {
	it('names the published length, and nothing where none is published', () => {
		expect(videoLengthHint(60_000)).toBe('Videos can be up to 60 seconds long.');
		expect(videoLengthHint(600_000)).toBe('Videos can be up to 10 minutes long.');
		expect(videoLengthHint(1_000)).toBe('Videos can be up to 1 second long.');
		expect(videoLengthHint(null)).toBe('');
	});
});

describe('the sign up resume window', () => {
	it('is named from what the server published, and not named without it', () => {
		expect(unconfirmed(10)).toContain(
			'press Try again within 10 minutes of sending to complete it.'
		);
		expect(unconfirmed(25)).toContain(
			'press Try again within 25 minutes of sending to complete it.'
		);
		expect(unconfirmed(1)).toContain('within 1 minute of sending to');
		const none = unconfirmed(null);
		expect(none).toContain('press Try again to complete it.');
		expect(none).not.toMatch(/\d/);
		expect(unconfirmed(10)).toContain('it may already exist.');
	});
});

describe('the session age for an identity reset', () => {
	it('is named from what the server published, and not named without it', () => {
		expect(codeNeeded(24)).toContain('A session less than 24 hours old needs one for a reset.');
		expect(codeNeeded(72)).toContain('A session less than 72 hours old needs one for a reset.');
		expect(codeNeeded(null)).toContain('A recent session needs one for a reset.');
		expect(codeNeeded(null)).not.toMatch(/\d/);
	});

	it('decides whether a session is young by the published hours', () => {
		const NOW = Date.parse('2026-12-20T12:00:00Z');
		const session = (hoursAgo: number) => [
			{
				id: '1',
				current: true,
				created_at: new Date(NOW - hoursAgo * 3_600_000).toISOString(),
				last_seen_at: '',
				user_agent: ''
			}
		];
		expect(sessionIsYoung(session(40), NOW, 72)).toBe(true);
		expect(sessionIsYoung(session(40), NOW, 24)).toBe(false);
		expect(sessionIsYoung(session(23.9), NOW, 24)).toBe(true);
		expect(sessionIsYoung(session(24), NOW, 24)).toBe(false);
		// With no published figure the client cannot tell, and the server decides.
		expect(sessionIsYoung(session(1), NOW, null)).toBeNull();
	});
});

describe('how long an export link works', () => {
	it('is named from the days the server published, and not named without it', () => {
		expect(exportExpired(7)).toBe(
			'Your last export has expired. An export link stops working after 7 days. You can ask for a new one.'
		);
		expect(exportExpired(1)).toContain('after 1 day.');
		const none = exportExpired(null);
		expect(none).toBe('Your last export has expired. You can ask for a new one.');
	});
});
