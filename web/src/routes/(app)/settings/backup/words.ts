// What the backup screen says. The warnings themselves are BACKUP_WARNINGS of lib/chat/backup.ts,
// so the screen and the code that refuses without them never differ. A device name is shown on its
// own, in <bdi>, never inside these sentences.

import type { Meta } from '#lib/api/types.ts';
import { duration } from '#lib/legal/tokens.ts';

export const BACKUP_TEXT = {
	title: 'Backup',
	lead: 'A backup keeps your chat history in an encrypted copy on the server. Only your recovery key opens it.',
	loading: 'Loading.',
	noChat:
		'This browser is not one of your devices yet, so it cannot keep a backup. You can still restore one into it.',
	// Off.
	enableTitle: 'Turn on backups',
	ackHistory: 'I understand this.',
	ackAttachments: 'I understand this.',
	keyLabel: 'Recovery key',
	keyHint:
		'The 52 characters from your recovery kit. This device keeps a key made from it to make each backup.',
	enable: 'Turn on backups',
	enabling: 'Backing up',
	// On, kept here.
	onTitle: 'Backups are on',
	last: 'Last backup your current recovery kit can open',
	lastNone: 'None yet',
	lastUnknown: 'Not known',
	lastGone: 'None on the server',
	unregistered:
		'Your old backup was removed from the server and the new one is not registered yet. This device keeps trying, and you can back up now to try again at once.',
	olderCopy:
		'The backup on the server was sealed under your earlier recovery key. This device has not made one under your new recovery key yet. Back up now to make one.',
	unknownKit:
		'This page could not check whether your recovery key has changed, so it cannot say which backup your kit opens. Try again in a moment.',
	missing:
		'The server has no backup of yours, though this device made one today. Back up now to make a new one.',
	unverified:
		'This page could not download the backup to check it, so it does not know that the copy on the server is the last one. Try again in a moment.',
	// The recovery key changed on another device.
	pausedTitle: 'Backups are paused',
	pausedBody:
		'You changed your recovery key, and this device does not have the new one. Backups made before that can no longer be restored, because your old recovery kit is refused. Enter your new recovery key to start backing up again.',
	pausedLegacyBody:
		'This backup was set up before this device could tell which recovery key it belongs to, so it is not known whether your current recovery kit opens it. Enter your recovery key to start backing up again.',
	resumeLabel: 'New recovery key',
	resume: 'Resume backups',
	resuming: 'Resuming',
	resumeDone: 'Backups are on again.',
	replaced:
		'The backup on the server is not the last one this device made. Back up now to replace it.',
	size: 'Size',
	now: 'Back up now',
	nowBusy: 'Backing up',
	nowDone: 'Backed up.',
	replacedEarlier:
		'Your earlier backup was sealed under your old recovery key and could not be kept. A new backup was made.',
	off: 'Turn off backups',
	offTitle: 'Turn off backups?',
	offBody:
		'The backup on the server is deleted, and this device forgets the key it kept for backups. Your chats on your devices stay.',
	offConfirm: 'Delete the backup',
	offKeep: 'Keep backups',
	offDone: 'Backups are off.',
	// Kept by another device.
	otherLead: 'keeps the backup. Only one device can.',
	otherOlder:
		'The only backup on the server was sealed under an earlier recovery key, so your current recovery key cannot open it. Move backups to this device to make a new one.',
	moveTitle: 'Move backups to this device?',
	moveBody:
		'The backup kept by the other device is replaced by one made here. The other device stops making backups.',
	moveConfirm: 'Move backups here',
	moveKeep: 'Leave them there',
	// Restore.
	restoreTitle: 'Restore from your backup',
	// The span an attachment stays on the server is the operator's setting, from GET /meta.
	restoreLead: (meta: Meta | null | undefined): string => {
		const days = meta?.retention?.chat_message_days;
		return `This brings back the history in your backup and the chat keys it remembers. Your recovery key unlocks it. ${
			days === undefined ? 'Older attachments' : `Attachments older than ${duration(days)}`
		} are not restored.`;
	},
	restore: 'Restore the backup',
	restoring: 'Restoring',
	restoreAsk: 'Restore anyway',
	restoreAskBody:
		'This device already holds chats. A restore adds what the backup has and keeps what is here.',
	restoreAskTitle: 'Restore into this device?',
	restoreDone: 'Your backup is restored.',
	restoreCount: (n: number) => (n === 1 ? 'One message was added.' : `${n} messages were added.`),
	restoreSkipped: (n: number) =>
		n === 1
			? 'One line of the backup could not be read.'
			: `${n} lines of the backup could not be read.`,
	people: (n: number) =>
		n === 1 ? 'This affects one of your contacts.' : `This affects ${n} of your contacts.`,
	openChats: 'Open your chats'
} as const;
