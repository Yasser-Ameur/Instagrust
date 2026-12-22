import { describe, expect, it } from 'vitest';
import type { StorageView } from '#lib/api/types.ts';
import { formatBytes, quotaBlock, quotaMessage, untilUtcMidnight, usageLine } from './messages.ts';
import { UploadFailure } from './upload.ts';
import { uploadMessage } from './messages.ts';

const GiB = 1024 ** 3;
const MiB = 1024 ** 2;

const storage: StorageView = {
	total_bytes: 3 * GiB,
	total_limit: 20 * GiB,
	day_bytes: 1.5 * GiB,
	day_limit: 2 * GiB
};

describe('formatBytes', () => {
	it('uses binary units, one decimal below 10', () => {
		expect(formatBytes(0)).toBe('0 bytes');
		expect(formatBytes(1)).toBe('1 byte');
		expect(formatBytes(999)).toBe('999 bytes');
		expect(formatBytes(1536)).toBe('1.5 KiB');
		expect(formatBytes(12.4 * MiB)).toBe('12 MiB');
		expect(formatBytes(2 * GiB)).toBe('2 GiB');
		expect(formatBytes(20 * GiB)).toBe('20 GiB');
		expect(formatBytes(1.25 * GiB)).toBe('1.3 GiB');
	});
});

describe('untilUtcMidnight', () => {
	it('says how long until the next UTC midnight, in hours and minutes', () => {
		expect(untilUtcMidnight(new Date('2026-12-06T20:40:00Z'))).toBe('3 hours and 20 minutes');
		expect(untilUtcMidnight(new Date('2026-12-06T23:00:00Z'))).toBe('1 hour');
		expect(untilUtcMidnight(new Date('2026-12-06T23:15:30Z'))).toBe('45 minutes');
		expect(untilUtcMidnight(new Date('2026-12-06T23:59:01Z'))).toBe('1 minute');
		expect(untilUtcMidnight(new Date('2026-12-06T00:00:00Z'))).toBe('24 hours');
		expect(untilUtcMidnight(new Date('2026-12-06T22:59:00Z'))).toBe('1 hour and 1 minute');
	});
});

describe('quotaMessage', () => {
	const now = new Date('2026-12-06T20:40:00Z');

	it('names the daily quota and when it resets', () => {
		expect(quotaMessage('daily', storage, now)).toBe(
			'You reached your daily upload limit of 2 GiB. It resets at midnight UTC, in 3 hours and 20 minutes.'
		);
	});

	it('names the stored total quota', () => {
		expect(quotaMessage('total', storage, now)).toBe(
			'Your photos and videos fill your storage limit of 20 GiB, so nothing more can be uploaded.'
		);
	});

	it('still names the quota when the limits are not known', () => {
		expect(quotaMessage('daily', null, now)).toBe(
			'You reached your daily upload limit. It resets at midnight UTC, in 3 hours and 20 minutes.'
		);
		expect(quotaMessage('total', null, now)).toBe(
			'Your photos and videos fill your storage limit, so nothing more can be uploaded.'
		);
	});

	it('is what an upload refused for a quota says', () => {
		expect(uploadMessage(new UploadFailure('quota_daily'), storage, now)).toContain(
			'daily upload limit'
		);
		expect(uploadMessage(new UploadFailure('quota_daily'), storage, now)).toBe(
			quotaMessage('daily', storage, now)
		);
		expect(uploadMessage(new UploadFailure('quota_total'), storage, now)).toBe(
			quotaMessage('total', storage, now)
		);
	});
});

describe('quotaBlock', () => {
	it('finds the quota a file would pass before it is sent', () => {
		expect(quotaBlock(storage, 0.4 * GiB)).toBeNull();
		expect(quotaBlock(storage, 0.5 * GiB)).toBeNull();
		expect(quotaBlock(storage, 0.5 * GiB + 1)).toBe('daily');
		expect(quotaBlock({ ...storage, day_bytes: 0, total_bytes: 20 * GiB - 10 }, 11)).toBe('total');
		expect(quotaBlock(null, 10 * GiB)).toBeNull();
	});
});

describe('usageLine', () => {
	it('shows today’s uploads and the stored total against their limits', () => {
		expect(usageLine(storage)).toBe('Uploaded today: 1.5 GiB of 2 GiB. Stored: 3 GiB of 20 GiB.');
	});
});
