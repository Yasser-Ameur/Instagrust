// What the upload, post and profile photo screens say. Every sentence comes from the tables
// below, keyed by a failure kind or the server's error code; the server's own message is never
// shown. Sentences the account screens already use come from #lib/auth/errors.ts.
import { ApiFailure } from '#lib/api/client.ts';
import type { StorageView } from '#lib/api/types.ts';
import { GENERIC, errorMessage } from '#lib/auth/errors.ts';
import { mediaFailureMessage } from './failure_words.ts';
import { NormalizeError, type NormalizeKind } from './normalize.ts';
import { UploadFailure, type UploadFailureKind } from './upload.ts';

// The words for a media failure code live apart, so the profile can use them without this module.
export { mediaFailureMessage };

const UNITS = ['KiB', 'MiB', 'GiB', 'TiB'];

// Binary units, as DESIGN and PRD state the limits (2 GiB, 20 GiB, 30 MiB).
export function formatBytes(n: number): string {
	if (n < 1024) return `${n} ${n === 1 ? 'byte' : 'bytes'}`;
	let value = n;
	let unit = -1;
	while (value >= 1024 && unit < UNITS.length - 1) {
		value /= 1024;
		unit++;
	}
	const shown = value < 10 ? value.toFixed(1).replace(/\.0$/, '') : String(Math.round(value));
	return `${shown} ${UNITS[unit]}`;
}

function plural(n: number, unit: string): string {
	return `${n} ${unit}${n === 1 ? '' : 's'}`;
}

// The time left until the next midnight UTC, when the daily quota resets (DESIGN 4.9.1), in
// whole minutes rounded up.
export function untilUtcMidnight(now: Date): string {
	const next = Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() + 1);
	const minutes = Math.max(1, Math.ceil((next - now.getTime()) / 60_000));
	const hours = Math.floor(minutes / 60);
	const rest = minutes % 60;
	if (hours === 0) return plural(rest, 'minute');
	if (rest === 0) return plural(hours, 'hour');
	return `${plural(hours, 'hour')} and ${plural(rest, 'minute')}`;
}

// PRD section 6, quota reached: the upload screen names the quota and when the daily one resets.
export function quotaMessage(
	quota: 'daily' | 'total',
	storage: StorageView | null,
	now: Date
): string {
	if (quota === 'daily') {
		const limit = storage ? ` of ${formatBytes(storage.day_limit)}` : '';
		return `You reached your daily upload limit${limit}. It resets at midnight UTC, in ${untilUtcMidnight(now)}.`;
	}
	const limit = storage ? ` of ${formatBytes(storage.total_limit)}` : '';
	return `Your photos and videos fill your storage limit${limit}, so nothing more can be uploaded.`;
}

// The quota a file of `bytes` would pass, checked before it is sent; the server checks again.
export function quotaBlock(storage: StorageView | null, bytes: number): 'daily' | 'total' | null {
	if (!storage) return null;
	if (storage.day_bytes + bytes > storage.day_limit) return 'daily';
	if (storage.total_bytes + bytes > storage.total_limit) return 'total';
	return null;
}

// R25: the user sees their usage.
export function usageLine(storage: StorageView): string {
	return (
		`Uploaded today: ${formatBytes(storage.day_bytes)} of ${formatBytes(storage.day_limit)}. ` +
		`Stored: ${formatBytes(storage.total_bytes)} of ${formatBytes(storage.total_limit)}.`
	);
}

// The live region speaks at every fifth of the upload, so a screen reader hears progress without
// a stream of numbers. `lastStep` is the step said last, -1 before the first.
export function progressAnnouncement(
	lastStep: number,
	sent: number,
	total: number
): { step: number; text: string | null } {
	const percent = total === 0 ? 100 : Math.floor((sent * 100) / total);
	const step = Math.floor(percent / 20);
	if (step <= lastStep) return { step: lastStep, text: null };
	return { step, text: `Uploading, ${step * 20} percent` };
}

const DEFAULT_WAIT_S = 10;

// A wait in words, as the account forms say it.
function waitWords(seconds: number | null): string {
	const s = seconds !== null && seconds > 0 ? seconds : DEFAULT_WAIT_S;
	if (s < 60) return plural(s, 'second');
	if (s < 3600) return plural(Math.ceil(s / 60), 'minute');
	return s === 3600 ? '1 hour' : 'more than an hour';
}

const UPLOAD: Record<Exclude<UploadFailureKind, 'quota_daily' | 'quota_total' | 'busy'>, string> = {
	too_large: 'This file is too large to upload.',
	unsupported_type: 'This photo cannot be uploaded here.',
	open_uploads:
		'You have too many unfinished uploads. Finish them or wait for them to expire, then try again.',
	processing:
		'Several of your uploads are still being processed. Wait for them to finish, then try again.',
	unavailable: 'The server cannot take uploads right now. Try again later.',
	gone: 'This upload expired before it finished. Choose the photo again.',
	incomplete: 'The upload did not arrive whole. Choose the photo again.',
	blocked: 'This file cannot be uploaded, because it was removed from the service before.',
	invalid: 'The server did not accept this upload. Reload the page and try again.',
	network: 'The upload kept failing. Check your connection and try again.',
	signed_out: 'You are signed out. Sign in again.',
	refused: 'This request was refused. Reload the page and try again.',
	server: GENERIC
};

export function uploadMessage(f: UploadFailure, storage: StorageView | null, now: Date): string {
	switch (f.kind) {
		case 'quota_daily':
			return quotaMessage('daily', storage, now);
		case 'quota_total':
			return quotaMessage('total', storage, now);
		case 'busy':
			// The 429 limit of the upload rate (DESIGN 4.4.3), and any limit this page does not know.
			return `You have uploaded a lot in a short time. Try again in ${waitWords(f.retryAfter)}.`;
		default:
			return UPLOAD[f.kind];
	}
}

const NORMALIZE: Record<NormalizeKind, string> = {
	unsupported: 'This file is not a photo the app can use. Choose a JPEG, PNG, WebP or HEIC photo.',
	heic: 'This browser cannot open HEIC photos. Choose a JPEG, PNG or WebP copy of the photo instead.',
	too_many_pixels: 'This photo has more than 50 megapixels. Choose a smaller one.',
	too_large:
		'This photo is still larger than 30 MiB after it was made smaller. Choose another one.',
	unreadable: 'This photo could not be opened. Choose another one.'
};

export function normalizeMessage(e: NormalizeError): string {
	return NORMALIZE[e.kind];
}

const GONE = 'The uploaded photo is no longer available. Choose it again.';

function common(failure: unknown): string {
	return errorMessage('me', failure, { minAge: 0, mode: 'open' });
}

// POST /posts answering 409 with limit unpublished (DESIGN 4.12, PRD section 6). The words "your
// profile" are a link to the author's profile on the new post page.
export const UNPUBLISHED_CAP =
	'You have 50 posts that are processing or failed. Delete the failed ones from your profile, then share again.';

// POST /posts (DESIGN 4.4.3): 404 media, 409 the cap on unfinished posts, 422 caption or media,
// 429 the posting limits.
export function postMessage(failure: unknown): string {
	if (failure instanceof ApiFailure) {
		if (failure.code === 'conflict' && failure.extra?.limit === 'unpublished')
			return UNPUBLISHED_CAP;
		if (failure.code === 'not_found') return GONE;
		if (failure.code === 'validation_failed')
			return 'The post was not accepted. Check the caption and try again.';
	}
	return common(failure);
}

// The profile photo change: preparation, upload, processing, then PUT /me/avatar (404 media,
// 409 media not ready yet).
export function avatarMessage(failure: unknown): string {
	if (failure instanceof NormalizeError) return normalizeMessage(failure);
	if (failure instanceof UploadFailure) return uploadMessage(failure, null, new Date());
	if (failure instanceof Error && failure.name === 'MediaFailed') {
		const code = (failure as Error & { code: string }).code;
		if (code === 'taking_long')
			return 'The photo is taking longer than usual. Try again in a minute.';
	}
	if (failure instanceof Error && failure.name === 'MediaFailed')
		return `Your photo could not be processed. ${mediaFailureMessage((failure as Error & { code: string }).code, 'image')}`;
	if (failure instanceof ApiFailure) {
		if (failure.code === 'not_found') return GONE;
		if (failure.code === 'conflict')
			return 'The photo is still being processed. Try again in a moment.';
		if (failure.code === 'validation_failed')
			return 'This photo was not accepted as your profile photo. Choose another one.';
	}
	return common(failure);
}
