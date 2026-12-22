// What the backup needs the user to know, for the banner of the signed in pages and the backup
// settings page. Bound to the user it was raised for. Only backup.ts writes it.
export type NoticeKind =
	| 'stale_key'
	| 'legacy_key'
	| 'role_lost'
	| 'failing'
	| 'unverified'
	| 'missing'
	| 'unregistered'
	| 'replaced';

export const NOTICE_SENTENCES: Record<NoticeKind, string> = {
	stale_key:
		'Your backup is paused. You changed your recovery key, and this device does not have the new one yet. Enter your new recovery key to start backing up again.',
	legacy_key:
		'Your backup is paused. It was set up before this device could tell which recovery key it belongs to, so the next backup waits for your recovery key. Enter it in the backup settings to start backing up again.',
	missing:
		'The server has no backup of yours, though this device made one today. Back up now from the backup settings.',
	role_lost: 'This device no longer keeps your backup. Another device took it over.',
	unregistered:
		'Your old backup was removed from the server and the new one is not registered yet. This device keeps trying. Open the backup settings if this stays.',
	failing: 'Your last backup was not made. Open the backup settings and back up now.',
	replaced:
		'The backup on the server was not made by this device. This device replaced it once and will not do it again for six hours. Open the backup settings.',
	unverified:
		'This device could not check your backup on the server several times in a row, so it does not know that the backup is intact. Check your connection, then open the backup settings.'
};

const state = $state<{ userId: string | null; kind: NoticeKind | null }>({
	userId: null,
	kind: null
});

// Moves each time the backup changed by itself, so an open settings page reads its state again.
const changes = $state({ n: 0 });

// Counts the copies of this device the server was found to hold, for each user: a backup that was
// stored, or one a lost answer hid and a later look found. A sentence about a failed backup is
// dropped when this moves after it was raised, because the copy is stored.
const stored = $state<Record<string, number>>({});

export const backupStored = (userId: string): number => stored[userId] ?? 0;
export function noteBackupStored(userId: string): void {
	stored[userId] = backupStored(userId) + 1;
	noteBackupChange();
}

export const backupChanged = (): number => changes.n;
export function noteBackupChange(): void {
	changes.n += 1;
}

// `quiet`: raised by a read of the state, which must not wake the page that is reading it.
export function setBackupNotice(userId: string, kind: NoticeKind, quiet = false): void {
	if (!quiet && (state.userId !== userId || state.kind !== kind)) noteBackupChange();
	state.userId = userId;
	state.kind = kind;
}

export function backupNotice(userId: string | null): { kind: NoticeKind; text: string } | null {
	if (userId === null || state.userId !== userId || state.kind === null) return null;
	return { kind: state.kind, text: NOTICE_SENTENCES[state.kind] };
}

export function clearBackupNotice(userId?: string): void {
	if (userId !== undefined && state.userId !== userId) return;
	if (state.kind !== null) noteBackupChange();
	state.userId = null;
	state.kind = null;
}

// Clears the notice only when it is one of these kinds: a check that found one thing fixed does
// not clear what it did not look at.
export function clearBackupNoticeKinds(userId: string, kinds: NoticeKind[], quiet = false): void {
	if (state.userId === userId && state.kind !== null && kinds.includes(state.kind)) {
		if (!quiet) noteBackupChange();
		state.userId = null;
		state.kind = null;
	}
}
