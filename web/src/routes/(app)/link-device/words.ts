// What the link screen says. A name a user gave a device is never put in these sentences; the page
// shows it on its own, in <bdi>.

export const LINK_TEXT = {
	title: 'Link a device',
	loading: 'Loading.',
	// The new device.
	showLead:
		'Open the app on a device you are already signed in on, go to Settings, then Security, then Link a new device, and scan this code. You can also copy the code and paste it there.',
	showWarn:
		'Scan this code only with a device of your own that you are signed in on. It works for 10 minutes, and a new one appears after that.',
	codeLabel: 'Code to copy',
	copy: 'Copy the code',
	copied: 'Copied.',
	copyFailed: 'Select the code and copy it yourself.',
	qrLabel: 'A QR code for your other device to scan',
	waiting: 'Waiting for your other device.',
	adding: 'Your other device confirmed this one. Bringing in your chats.',
	done: 'This device is linked. Your chats appear as your other device adds this one, which can take a minute.',
	openChats: 'Open your chats',
	again: 'Show a new code',
	// The link began and did not finish.
	stalled:
		'The link did not finish. Your other device confirmed this one but has not sent your chats yet. It may have lost its connection or been closed. This page keeps waiting.',
	unfinished:
		'Your other device confirmed this device, but your chats did not arrive, and this page can no longer receive them.',
	startOver: 'Remove this device and start over',
	startingOver: 'Removing this device',
	startOverNote:
		'This removes the unfinished device and signs you out here. Sign in again to get a new code. You can also unlock this browser with your recovery key below.',
	// A recovery key instead.
	keyTitle: 'No other device at hand?',
	keyLead:
		'Enter your recovery key to unlock this browser. It is the 52 characters from your recovery kit. Your history comes back only if you restore a backup.',
	keyLabel: 'Recovery key',
	keyGo: 'Unlock this browser',
	keyBusy: 'Unlocking',
	keyDone:
		'This browser is unlocked and added as a device. Your chats appear as your other devices add it. To bring back your history, restore your backup.',
	restore: 'Restore your backup',
	// The existing device.
	scanTitle: 'Link a new device',
	scanLead:
		'On the new device, open the app and sign in. It shows a code. Scan the code here, or paste it.',
	scanning: 'Reading the code.',
	confirmTitle: 'Link this device?',
	confirmWho: 'Name of the new device',
	confirmWarn:
		'It will be able to read all your chats, and it receives your chat key and your chat history from this device. Link it only if it is yours and you are holding it.',
	cancel: 'Choose another code',
	linking: 'Linking. Keep this page open.',
	linkedDone: 'The device is linked. It joins your chats in a moment.',
	sendFailed:
		'The new device is confirmed, but your chats could not be sent to it yet. Nothing was lost, and you do not need a new code.',
	retry: 'Try again',
	// A removed device made the chat key due for a change, which the server asks for before it takes
	// a new device; the sentence of the failure itself is DEVICE_SENTENCES.rotation_due.
	rotationDue: 'A device was removed, so your chat key must change before a new device can join.',
	rotateHere:
		'You are on one of your devices now, so you can change the key here. Confirm it is you and save the new recovery key. Then the two screens show a code to compare, and the link goes on with this same code.',
	rotateTitle: 'Change your chat key first',
	rotationLate:
		'A device was removed while you compared the codes, so your chat key must change first. Nothing was sent. Start again from the other device.',
	addsWaiting: 'Some chats are still being added. Keep the app open for a minute.',
	another: 'Link another device',
	// The comparison of the codes on both devices (Revision 77).
	compareTitle: 'Compare the codes',
	compareWaiting: 'Waiting for your new device to show its code.',
	compareLead:
		'Your new device now shows a code of six digits. Look at it and check that it is the same as this one.',
	compareCode: 'Code on this device',
	compareSame: 'The code on my other device is the same',
	compareDifferent: 'They are different',
	differentTitle: 'Nothing was sent',
	differentNote:
		'The codes should be the same. Someone may be trying to add a device to your account. Open your devices, remove the one you do not know, and start again.',
	differentDevices: 'Open your devices',
	stoppedTitle: 'Nothing was sent',
	startAgain: 'Start again',
	tryAgain: 'Try again',
	pendingMany: (n: number) =>
		`${n} devices are waiting to be linked. Check that the code on the device in your hand is the one you see here.`,
	// The new device.
	newCompareTitle: 'Compare this code',
	newCompareNote:
		'Check that your other device shows the same code. If the codes are different, stop. Do not confirm anything on the other device, and remove this device from your devices.',
	noChat: 'This browser is not ready to link a device yet.',
	devices: 'Your devices'
} as const;

// When a device was registered, in words a person can compare with the clock.
export function registeredWords(createdAt: string | null, now: number): string {
	const at = createdAt ? Date.parse(createdAt) : NaN;
	if (!Number.isFinite(at)) return '';
	const minutes = Math.max(0, Math.floor((now - at) / 60_000));
	if (minutes < 1) return 'This device was registered just now.';
	if (minutes < 60)
		return `This device was registered ${minutes} ${minutes === 1 ? 'minute' : 'minutes'} ago.`;
	const hours = Math.floor(minutes / 60);
	if (hours < 48)
		return `This device was registered ${hours} ${hours === 1 ? 'hour' : 'hours'} ago.`;
	return `This device was registered ${Math.floor(hours / 24)} days ago.`;
}
