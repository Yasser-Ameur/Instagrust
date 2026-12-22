// Every error code each route of this revision can answer (DESIGN 4.4.1 and 4.4.3) reaches a fixed
// sentence, and the server's own message is never shown.
import { describe, expect, it } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { GENERIC } from '#lib/auth/errors.ts';
import {
	avatarMessage,
	mediaFailureMessage,
	normalizeMessage,
	postMessage,
	uploadMessage
} from './messages.ts';
import { MediaFailed } from './profile.ts';
import { NormalizeError, type NormalizeKind } from './normalize.ts';
import { UploadFailure, failureKind, type UploadStage } from './upload.ts';

// Codes any route may answer: an unreadable body, a 429 where DESIGN 4.12 names a rate action, a
// session that ended, a foreign Origin on a write, a failure of the server, or no answer at all.
const ANY: [string, number][] = [
	['bad_request', 400],
	['unauthenticated', 401],
	['forbidden', 403],
	['rate_limited', 429],
	['internal', 500],
	['unavailable', 503],
	['unavailable', 0]
];

const UPLOAD_CODES: Record<UploadStage, [string, number][]> = {
	create: [
		...ANY,
		['payload_too_large', 413],
		['unsupported_media_type', 415],
		['validation_failed', 422],
		['quota_exceeded', 403]
	],
	put: [...ANY, ['not_found', 404], ['payload_too_large', 413], ['offset_mismatch', 409]],
	head: [...ANY, ['not_found', 404]],
	complete: [...ANY, ['not_found', 404], ['conflict', 409], ['validation_failed', 422]]
};

const POST_CODES: [string, number][] = [
	...ANY,
	['not_found', 404],
	['validation_failed', 422],
	['payload_too_large', 413],
	['unsupported_media_type', 415]
];

const AVATAR_CODES: [string, number][] = [
	...ANY,
	['not_found', 404],
	['conflict', 409],
	['validation_failed', 422]
];

const now = new Date('2026-12-06T12:00:00Z');

function failure(code: string, status: number, extra: Record<string, unknown> | null = null) {
	return new ApiFailure(code, status, 'server words that must never show', null, extra);
}

describe('upload failures', () => {
	for (const [stage, codes] of Object.entries(UPLOAD_CODES) as [
		UploadStage,
		[string, number][]
	][]) {
		for (const [code, status] of codes) {
			it(`${stage} ${status} ${code} has its own sentence`, () => {
				const extra = code === 'quota_exceeded' ? { quota: 'daily' } : null;
				const kind = failureKind(stage, failure(code, status, extra));
				const text = uploadMessage(new UploadFailure(kind), null, now);
				expect(text).not.toBe('');
				expect(text).not.toContain('server words');
				if (code !== 'internal') expect(kind, `${stage} ${code}`).not.toBe('server');
			});
		}
	}

	it('tells the daily and the total quota apart', () => {
		expect(failureKind('create', failure('quota_exceeded', 403, { quota: 'daily' }))).toBe(
			'quota_daily'
		);
		expect(failureKind('create', failure('quota_exceeded', 403, { quota: 'total' }))).toBe(
			'quota_total'
		);
	});

	it('tells too many open uploads from the other 429 limits', () => {
		const kindOf = (limit: unknown) =>
			failureKind('create', failure('rate_limited', 429, limit === undefined ? null : { limit }));
		expect(kindOf('open_uploads')).toBe('open_uploads');
		for (const limit of ['rate', 'something_new', 7, undefined])
			expect(kindOf(limit), String(limit)).toBe('busy');
		// Assets still being processed end when they are done, not after a time: no wait is named.
		expect(kindOf('open_media')).toBe('processing');
		const words = uploadMessage(new UploadFailure('processing', 1), null, now);
		expect(words).toContain('still being processed');
		expect(words).not.toMatch(/\d/);
		expect(uploadMessage(new UploadFailure('open_uploads', 30), null, now)).toBe(
			'You have too many unfinished uploads. Finish them or wait for them to expire, then try again.'
		);
	});

	it('gives each kind a different sentence', () => {
		const kinds = [
			'quota_daily',
			'quota_total',
			'too_large',
			'unsupported_type',
			'busy',
			'processing',
			'open_uploads',
			'unavailable',
			'gone',
			'incomplete',
			'blocked',
			'invalid',
			'network',
			'signed_out',
			'refused',
			'server'
		] as const;
		const texts = kinds.map((k) => uploadMessage(new UploadFailure(k), null, now));
		expect(new Set(texts).size).toBe(kinds.length);
	});

	it('says the wait of a 429 in words', () => {
		expect(uploadMessage(new UploadFailure('busy', 90), null, now)).toContain('2 minutes');
	});
});

describe('post failures', () => {
	for (const [code, status] of POST_CODES) {
		it(`POST /posts ${status} ${code} has a sentence`, () => {
			const text = postMessage(failure(code, status));
			expect(text).not.toBe('');
			expect(text).not.toContain('server words');
			if (code !== 'internal') expect(text).not.toBe(GENERIC);
		});
	}
});

describe('the cap on unfinished posts', () => {
	it('POST /posts 409 with limit unpublished says the sentence of PRD section 6', () => {
		expect(postMessage(failure('conflict', 409, { limit: 'unpublished' }))).toBe(
			'You have 50 posts that are processing or failed. Delete the failed ones from your profile, then share again.'
		);
	});
});

describe('avatar failures', () => {
	for (const [code, status] of AVATAR_CODES) {
		it(`PUT /me/avatar ${status} ${code} has a sentence`, () => {
			const text = avatarMessage(failure(code, status));
			expect(text).not.toBe('');
			expect(text).not.toContain('server words');
			if (code !== 'internal') expect(text).not.toBe(GENERIC);
		});
	}
});

describe('photo preparation and processing failures', () => {
	it('has a sentence for every preparation failure', () => {
		const kinds: NormalizeKind[] = [
			'unsupported',
			'heic',
			'too_many_pixels',
			'too_large',
			'unreadable'
		];
		const texts = kinds.map((k) => normalizeMessage(new NormalizeError(k)));
		for (const t of texts) expect(t).not.toBe('');
		expect(new Set(texts).size).toBe(kinds.length);
		expect(normalizeMessage(new NormalizeError('heic'))).toContain('HEIC');
	});

	it('explains every media failure code in words', () => {
		const codes = [
			'unsupported_format',
			'bad_container',
			'too_many_pixels',
			'too_large',
			'too_small',
			'corrupt',
			'too_long',
			'not_vertical',
			'no_video_stream',
			'frame_rate_too_high',
			'timeout',
			'killed',
			'internal'
		];
		for (const code of codes) {
			for (const kind of ['image', 'video'] as const) {
				const text = mediaFailureMessage(code, kind);
				expect(text, code).not.toBe('');
				expect(text, code).not.toContain('_');
			}
			// A photo's failure never speaks of a video or a reel, and a video's never of a photo.
			expect(mediaFailureMessage(code, 'image'), code).not.toMatch(/video|reel/i);
			expect(mediaFailureMessage(code, 'video'), code).not.toMatch(/photo|picture/i);
		}
		expect(mediaFailureMessage('something_new', 'image')).not.toBe('');
	});
});

describe('sentences fixed by the design', () => {
	it('uses the fixed words', () => {
		expect(normalizeMessage(new NormalizeError('unreadable'))).toBe(
			'This photo could not be opened. Choose another one.'
		);
		expect(uploadMessage(new UploadFailure('unsupported_type'), null, now)).toBe(
			'This photo cannot be uploaded here.'
		);
		expect(uploadMessage(new UploadFailure('incomplete'), null, now)).toBe(
			'The upload did not arrive whole. Choose the photo again.'
		);
		expect(mediaFailureMessage('too_small', 'image')).toBe('The photo is too small.');
		expect(mediaFailureMessage('too_small', 'video')).toBe('The video is too small to show.');
		expect(avatarMessage(new MediaFailed('too_small'))).toBe(
			'Your photo could not be processed. The photo is too small.'
		);
		expect(mediaFailureMessage('frame_rate_too_high', 'video')).toBe(
			'The video has too many frames per second to show.'
		);
	});
});
