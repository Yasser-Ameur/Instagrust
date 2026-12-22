import type { Meta } from '#lib/api/types.ts';
import { keptMeta } from '#lib/meta.ts';

// The limits an operator sets, which GET /meta publishes (`limits`), as the screens say them. A
// sentence takes the figure from the answer and, where the answer has none, says nothing about it.

const plural = (n: number, unit: string): string => `${n} ${unit}${n === 1 ? '' : 's'}`;

export const minutesWords = (minutes: number): string => plural(minutes, 'minute');
export const hoursWords = (hours: number): string => plural(hours, 'hour');

// A length of video: whole minutes from two, else seconds, with a fraction only when there is one.
export function lengthWords(ms: number): string {
	if (ms >= 120_000 && ms % 60_000 === 0) return minutesWords(ms / 60_000);
	const seconds = Math.round(ms / 100) / 10;
	return plural(seconds, 'second');
}

// The line under the capture page that says how long a video may be: the published length, and
// nothing where the answer has none.
export const videoLengthHint = (ms: number | null): string =>
	ms === null ? '' : `Videos can be up to ${lengthWords(ms)} long.`;

// The published figure when it is usable, else null.
function figure(value: number | undefined): number | null {
	return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : null;
}

export const videoLimitMs = (meta: Meta | null = keptMeta()): number | null =>
	figure(meta?.limits?.max_video_duration_ms);
export const resumeMinutes = (meta: Meta | null = keptMeta()): number | null =>
	figure(meta?.limits?.signup_resume_minutes);
export const resetSessionHours = (meta: Meta | null = keptMeta()): number | null =>
	figure(meta?.limits?.identity_reset_session_hours);
export const exportLinkDays = (meta: Meta | null = keptMeta()): number | null =>
	figure(meta?.retention?.export_link_days);
