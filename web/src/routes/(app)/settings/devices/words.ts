// What the device list says (DESIGN 4.10.2). A name a user gave a device is never put in these
// sentences; it is shown on its own, in <bdi>, by the row.

export const DEVICES_TEXT = {
	title: 'Your devices',
	lead: 'Each browser or phone where you read your chats is a device. Remove one you no longer use or do not recognise.',
	loading: 'Loading your devices.',
	failed: 'Your devices could not be loaded. Check your connection and try again.',
	retry: 'Try again',
	empty: 'You have no devices yet. This browser is not added to your chats.',
	thisBrowser: 'This browser',
	pending: 'Waiting to be confirmed',
	active: 'Active',
	removed: 'Removed',
	signedOut: 'Signed out',
	remove: 'Remove',
	removeTitle: 'Remove this device?',
	removeOther:
		'It is signed out at once and can no longer send or read your chats. Chats already stored on it stay there until its data is cleared. Your chat key then changes, and you save a new recovery key.',
	removeOwn:
		'You are signed out of this browser at once, and it can no longer send or read your chats. Chats already stored in this browser stay here until its data is cleared. Your chat key then changes the next time one of your other devices opens the app, and you save a new recovery key there.',
	removeConfirm: 'Remove device',
	keep: 'Keep it',
	removedDone: 'Device removed.',
	rotateTitle: 'Change your chat key',
	rotateLead:
		'A device was removed, so your chat key must change. Confirm it is you to change it now. You then save a new recovery key.',
	keyChanged:
		'Your chat key changed in a way this browser could not confirm, so it keeps the key it trusted. Check your devices above and remove any you do not know.',
	unlockTitle: 'Unlock your chats here',
	unlockLead:
		'This browser does not hold your chat key. Enter your recovery key to unlock it. It is the 52 characters from your recovery kit.',
	recoveryKey: 'Recovery key',
	unlock: 'Unlock this browser',
	unlocking: 'Unlocking',
	unlocked: 'This browser is unlocked and added as a device.',
	addTitle: 'Add this browser',
	addLead: 'This browser is not one of your devices yet.',
	add: 'Add this browser',
	adding: 'Adding',
	added: 'This browser is added as a device.'
} as const;

const DAY = 86_400_000;

// How long a device's certificate has left, in words.
export function confirmedWords(expiresAtMs: number | null, now: number): string {
	if (expiresAtMs === null) return 'Not confirmed yet';
	const left = expiresAtMs - now;
	if (left <= 0) return 'Confirmation has run out';
	const days = Math.floor(left / DAY);
	if (days === 0) return 'Confirmation runs out today';
	return days === 1 ? 'Confirmed for 1 more day' : `Confirmed for ${days} more days`;
}

export function addedWords(createdAt: string, now: number): string {
	const at = Date.parse(createdAt);
	if (Number.isNaN(at)) return '';
	const days = Math.floor((now - at) / DAY);
	if (days <= 0) return 'Added today';
	return days === 1 ? 'Added yesterday' : `Added ${days} days ago`;
}
