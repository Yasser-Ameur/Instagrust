// The words of the chat screens, with nothing imported, so a screen can show them without loading
// the chat. Each sentence is one the product says to the user.

export type ContactKind = 'rotated' | 'reset' | 'unexplained';

// The only wording the product may use about what chat encryption does (THREAT-MODEL 7.1, R36).
export const STATEMENT =
	"Messages, photos, videos and voice notes you send in chats are end-to-end encrypted with MLS (RFC 9420) on each device you approve from another of your devices or with your recovery key. Our server stores and forwards them encrypted and cannot read them, as long as the app code it sends your browser is the code we publish. If a contact's identity is reset, the app warns you and waits for your confirmation before encrypting to their new devices. Our server can see who you talk to, when, and how much.";

export const STATEMENT_BUTTON = 'I understand';

// The sentence of the design, word for word.
export function rotatedSentence(name: string): string {
	return `${name}'s security key changed. Their previous key approved the change. If you were not expecting it, compare security codes with ${name} before sharing anything private.`;
}

export function contactSentence(kind: ContactKind, name: string): string {
	switch (kind) {
		case 'rotated':
			return rotatedSentence(name);
		case 'reset':
			return `${name} reset their security key. That happens when someone loses every device and their recovery key, and it can also mean another person took over the account. Nothing is encrypted to their new devices until you confirm.`;
		case 'unexplained':
			return `${name}'s security key changed and nothing could confirm the change. Nothing is encrypted to their new devices until you confirm.`;
	}
}

export const CONTACT_CONFIRM: Record<ContactKind, string> = {
	rotated: 'Got it',
	reset: 'Trust the new key',
	unexplained: 'Trust the new key'
};

export const CONTACT_AFTER =
	'After you confirm, open the security code of the chat and compare it with theirs.';

export const WORDS = {
	rotationDue: 'This person is changing their security key right now. Try again in a few minutes.',
	noDevice: 'This person has no device that can receive chats yet.',
	refused:
		'A change to this chat could not be verified, so this device stopped sending here and asked to rejoin. Compare security codes with the other people before sharing anything private.',
	gap: 'This device was away for too long to read some messages. It asked to rejoin the chat and will not show those messages.',
	acknowledge: 'I understand',
	rejoining: 'Rejoining this chat. You can send again when it is done.',
	closedEvicted: 'You are no longer in this chat.',
	formerMember: 'You are no longer in this conversation.',
	closedLeft: 'You left this chat.',
	closedDeclined: 'You declined this chat.',
	startAgain: 'Start the chat again',
	unreadable: 'This message could not be decrypted on this device.',
	unsupported: 'Unsupported message',
	notSent: 'Not sent. Tap to try again.',
	maybeSent: 'Not sure this was sent. Tap to try again.',
	sending: 'Sending',
	sent: 'Sent',
	requestHidden: 'Accept to read their messages.',
	noDeviceHere:
		'This browser is not set up for chats yet. Add it as a device in the device settings first.',
	ownKey:
		'Your own chat key needs a look before you add anyone. Check your devices in the device settings.',
	tryAgain: 'Try again',
	openDevices: 'Open your devices',
	tooLong: 'That message is too long.',
	closedSend: 'This chat is closed.',
	notAccepted: 'Accept this chat to reply.',
	restart: 'Restart encryption for this group',
	restartWhy:
		'This device could not rejoin the group. As the group admin you can start its encryption again; every member device is added to the new group.',
	restartAdmin: 'The group admin must restart encryption for this group.',
	chatOff: 'Chat is not available.',
	cannotMessage: 'You cannot message this person.',
	tooMany: 'You are doing that too often.',
	unavailable: 'The chat could not reach the server. Try again.',
	generic: 'Something went wrong. Try again.',
	missing: 'Some messages from here may be missing. This device stopped and rejoined the chat.',
	storage:
		'This browser could not save the chat. Free some space or reopen the chat, then try again.',
	sessionEnded: 'The chat was closed before this finished.'
};

// The words of attachments and voice notes (DECISIONS Revision 64). Plain sentences, no dash.
export const ATTACH = {
	expired: 'Attachment expired',
	refused: 'This file did not pass its check, so it was not opened. Ask them to send it again.',
	loadFailed: 'The file could not be loaded. Check your connection, then tap to try again.',
	opening: 'Opening',
	openPhoto: 'Open photo',
	openVideo: 'Open video',
	openVoice: 'Play voice message',
	openFile: 'Open file',
	save: 'Save file',
	photo: 'Photo',
	video: 'Video',
	voice: 'Voice message',
	file: 'File',
	attachMedia: 'Photo or video',
	attachFile: 'File',
	record: 'Record a voice message',
	cancelRecord: 'Cancel recording',
	sendVoice: 'Send voice message',
	recording: 'Recording',
	recorded: 'Recording ready',
	voiceBusy: 'Another message is still being sent. Your recording is kept. Tap Send to try again.',
	voiceKept: 'The voice message was not sent. Your recording is kept. Tap Send to try again.',
	voiceTooShort: 'That recording was too short. Hold on a little longer and try again.',
	photoFailed: 'That photo could not be prepared. Choose a JPEG, PNG, WebP or HEIC photo.',
	keepsDetails:
		'This file keeps details such as where and on what device it was made, and this app cannot remove them.',
	sendAnyway: 'Send anyway',
	pickBusy: 'Another message is still being sent. Choose the file again in a moment.',
	stoppedAtLimit: 'The recording stopped at 10 minutes. You can send it now.',
	micDenied:
		'The microphone is blocked. Allow it for this site in your browser settings, then tap the microphone again.',
	micMissing: 'No microphone was found on this device.',
	micBusy: 'The microphone is in use by another app. Close it, then try again.',
	micWaiting: 'Waiting for permission. Allow the microphone in your browser.',
	micFailed: 'The microphone could not start. Try again.',
	micUnsupported: 'This browser cannot record voice messages.',
	empty: 'That file is empty.',
	tooLarge: 'That file is too large. The limit is about 100 MB.',
	typeRefused: 'That type of file cannot be sent.',
	sending: 'Sending',
	cancelSend: 'Cancel',
	quotaDaily: 'You reached the upload limit for today. Try again tomorrow.',
	quotaTotal: 'Your storage is full. Delete some posts or files, then try again.',
	network: 'The upload could not reach the server. Try again.',
	busy: 'The server is busy. Try again in a moment.',
	signedOut: 'You are signed out. Sign in again to send files.',
	failed: 'The file could not be sent. Try again.'
};

// The words of group chats (DESIGN 4.10.6, 4.10.8, 4.10.10). Plain sentences, no dash. Each control
// says in one sentence what it will do; a removal and a leave also say what stays.
const GROUP_FULL = 'This group is full. It holds up to 64 people.';
export const GROUP = {
	newGroup: 'New group',
	makeGroup: 'Make a group',
	createButton: 'Create group',
	createHelp:
		'Pick at least two people. They get a request to join, and the group has up to 64 people, you included.',
	minorRule: 'A person under 18 can be in a group only with people they follow.',
	searchLabel: 'Find people by username',
	picked: 'People in this group',
	toAdd: 'People to add',
	nobodyPicked: 'No one picked yet.',
	needTwo: 'Pick at least two people to make a group.',
	searching: 'Searching',
	noResults: 'No users found.',
	pick: 'Add to the group',
	unpick: 'Take out of the group',
	pickedAlready: 'Already picked',
	tooMany: 'A group holds up to 64 people, you included.',
	full: GROUP_FULL,
	members: 'Members',
	membersOf: 'Members of this group',
	admin: 'Admin',
	you: 'You',
	waiting: 'Waiting to accept',
	gone: 'No longer in the group',
	addTitle: 'Add people',
	addHelp: 'They see only the messages sent after you add them.',
	addButton: 'Add to group',
	addMore: 'Add more people',
	removeButton: 'Remove',
	removeConfirm: 'Remove from group',
	leaveButton: 'Leave group',
	leaveConfirm: 'Leave',
	cancel: 'Cancel',
	securityCode: 'Security code',
	closeCode: 'Close',
	invited: 'You were invited to a group. Accept it to read the messages and to reply.',
	invitation: 'Group invitation',
	formerMember: 'A former member',
	alone: 'Only you in this group',
	nameLabel: 'Group name (optional)',
	nameHelp: 'Only the people in the group can read the name. The server never sees it.',
	nameCurrent: 'Group name',
	nameNone: 'This group has no name yet.',
	nameInput: 'New group name',
	nameSave: 'Save name',
	nameClear: 'Remove name',
	nameSaved: 'Name saved.',
	nameStatement:
		'Open the conversation and read the note about encryption first, then save the name.',
	nameFailed: 'The name could not be saved. Try again.',
	nameWhy: (reason: string | undefined): string =>
		reason === 'long'
			? 'Use 64 characters or fewer for the group name.'
			: reason === 'control'
				? 'The group name cannot hold line breaks or control characters.'
				: reason === 'invisible'
					? 'The group name needs at least one visible character.'
					: 'That group name cannot be used.',
	named: (who: string, name: string): string => `${who} named the group ${name}`,
	unnamed: (who: string): string => `${who} removed the group name`,
	closedMembers: 'You are no longer in this group, so its members are not shown.',
	hiddenNote: 'A person whose account is being deleted is not shown here.',
	removeAsk: (name: string): string =>
		`${name} will stop receiving new messages. Messages already on their devices stay there.`,
	leaveAsk: (next: string | null, admin: boolean): string => {
		const base =
			'You will stop receiving new messages from this group. Messages already on your devices stay there.';
		if (!admin) return base;
		return next
			? `${base} ${next} joined the group first after you, so ${next} becomes the admin.`
			: `${base} No one else can take over as admin.`;
	},
	roomFor: (n: number): string =>
		n <= 0 ? GROUP_FULL : `There is room for ${n} more ${n === 1 ? 'person' : 'people'}.`,
	cannotAdd: (name: string): string =>
		`${name} cannot be added to this group. You can add only people you can message. A person under 18 can be in a group only with people they follow.`,
	underEighteen:
		'This change is not allowed. A person under 18 can be in a group only with people they follow. Take out anyone they do not follow, then try again.',
	noDeviceNamed: (name: string): string => `${name} has no device that can receive chats yet.`,
	onlyAdmin: 'Only the admin can remove people from this group.',
	notInGroup: 'That person is no longer in this group.',
	cannotAddSomeone: 'One of these people cannot be added. You can add only people you can message.'
};
