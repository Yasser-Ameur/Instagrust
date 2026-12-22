// The security events of DESIGN 4.4.2 in words. Each says what the server recorded, no more.

export const EVENT_SENTENCES: Record<string, string> = {
	'auth.recovery_used': 'A recovery code was used on your account.',
	'auth.password_changed': 'Your password was set or changed.',
	'auth.passkey_added': 'A passkey was added to your account.',
	'auth.passkey_removed': 'A passkey was removed from your account.',
	'auth.recovery_codes_regenerated':
		'New recovery codes were made, and the old ones stopped working.',
	'identity.rotated': 'Your chat identity was renewed.',
	'identity.reset': 'Your chat identity was reset.',
	'device.certified': 'A device was added to your chats.',
	'device.revoked': 'A device was removed from your chats.',
	'auth.login_failed_burst':
		'Sign in to your account was refused for a while after too many attempts.',
	'auth.passkey_clone_suspected':
		'One of your passkeys may have been copied. Check your passkeys and remove any you do not trust.'
};

export function eventSentence(action: string): string {
	return EVENT_SENTENCES[action] ?? 'A security change was made to your account.';
}

export function eventTime(at: string): string {
	return new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
}
