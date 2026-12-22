import { BackupError, type BackupState } from '#lib/chat/backup.ts';

// Whether the failure sentence of a paused backup has outlived its card: the sentence was raised for
// the pause, and the state read now shows no pause.
export function staleFailureGone(failedStale: boolean, state: BackupState): boolean {
	return failedStale && !(state.kind === 'mine' && state.stale);
}

// The sentence of a step that stores a copy (a backup, a takeover, a turn on) is about the copy not
// being stored. Steps that fail on what the person typed or on who keeps the backup are not.
const NOT_STORING = new Set([
	'warnings',
	'bad_key',
	'wrong_key',
	'role_taken',
	'needs_confirm',
	'none',
	'pins_disagree',
	'unreadable',
	'not_holder',
	'stale_key',
	'older_backup'
]);

export function isStoreFailure(e: unknown): boolean {
	return !(e instanceof BackupError && NOT_STORING.has(e.kind));
}

// A copy of this device was stored after the sentence was raised: it no longer holds.
export function storeFailureGone(raisedAt: number | null, stored: number): boolean {
	return raisedAt !== null && stored > raisedAt;
}
