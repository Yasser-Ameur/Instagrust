// The failure sentence of a paused backup goes with
// the paused card, when another tab or the upkeep ended the pause.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import type { BackupState } from '#lib/chat/backup.ts';
import { isStoreFailure, staleFailureGone, storeFailureGone } from './stale_failure.ts';
import { BackupError } from '#lib/chat/backup.ts';
import { DeviceError } from '#lib/chat/device.ts';

const mine = (stale: boolean) => ({ kind: 'mine', stale }) as unknown as BackupState;

describe('the pause alert', () => {
	it('goes when the card goes', () => {
		expect(staleFailureGone(true, mine(false))).toBe(true);
		expect(staleFailureGone(true, { kind: 'off' } as BackupState)).toBe(true);
	});
	it('stays while the card stands, and an alert about something else stays', () => {
		expect(staleFailureGone(true, mine(true))).toBe(false);
		expect(staleFailureGone(false, mine(false))).toBe(false);
	});
});

// The failure sentence of a step that stores a copy goes when a copy was
// stored after it was raised (a lost answer found at the 30 second look, or the next backup).

describe('the sentence of a backup that did not store', () => {
	it('goes when a copy was stored after it was raised, and not before', () => {
		expect(storeFailureGone(3, 4)).toBe(true);
		expect(storeFailureGone(3, 3)).toBe(false);
		expect(storeFailureGone(null, 9)).toBe(false);
	});
	it('is raised only by the steps that store', () => {
		expect(isStoreFailure(new BackupError('unreachable'))).toBe(true);
		expect(isStoreFailure(new BackupError('unregistered'))).toBe(true);
		expect(isStoreFailure(new BackupError('upload'))).toBe(true);
		expect(isStoreFailure(new DeviceError('unreachable'))).toBe(true);
		expect(isStoreFailure(new BackupError('wrong_key'))).toBe(false);
		expect(isStoreFailure(new BackupError('stale_key'))).toBe(false);
		expect(isStoreFailure(new BackupError('role_taken'))).toBe(false);
	});
	it('is wired on the page: the number is noted with the sentence and read again with the state', () => {
		const page = readFileSync(new URL('./+page.svelte', import.meta.url), 'utf8');
		expect(page).toContain(
			"failedStoredAt = isStoreFailure(e) ? backupStored(userId ?? '') : null;"
		);
		expect(page).toContain("storeFailureGone(failedStoredAt, backupStored(userId ?? ''))");
	});
});
