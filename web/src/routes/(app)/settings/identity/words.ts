// What the identity reset page says. The history loss comes first, in plain words (DESIGN 4.10.2).

export const HISTORY_LOSS =
	'If you have lost every device and your recovery key, your chat history is lost for good. A reset cannot bring it back, and nobody else can either.';
export const ONLY_IF =
	'Reset only if no device of yours still opens your chats and you have no recovery key. If you still have either, use it instead.';
export const RESET_EFFECTS =
	'A reset gives you a new chat key. Every device of yours is removed and signed out, and your contacts see that your identity was reset.';
export const EARLIER_CHANGE =
	'An earlier change of your chat key went through. Save the new recovery kit now.';
export const RESET_DONE = 'Your chat identity is reset. This browser holds the new chat key.';
export const ROTATE_DONE = 'Your chat key is changed. This browser holds the new key.';

// A device certified while a rotation ran is not in its certificates, so the server signs it out.
export function revokedWords(names: string[]): string {
	return names.length === 1
		? `The change signed out a device added while it ran: ${names[0]}. Add it again from that device.`
		: `The change signed out devices added while it ran: ${names.join(', ')}. Add them again from each device.`;
}
