// Recovery (DESIGN 4.4.3): a recovery code and the username set a new password and sign in. The
// server ends every other session of the user and records the use as a security event.

import { api } from '#lib/api/client.ts';
import type { Me } from '#lib/api/types.ts';
import { passwordProblem } from '#lib/auth/password.ts';
import { setMe } from '#lib/auth/session.svelte.ts';

export type RecoverFields = { username: string; code: string; password: string };

// The checks the server makes before anything else, in its words: a code is 12 characters of
// Crockford base32 with or without hyphens and spaces, a password 12 to 128 bytes.
export function validateRecover(f: RecoverFields): Partial<Record<keyof RecoverFields, string>> {
	const errors: Partial<Record<keyof RecoverFields, string>> = {};
	if (f.username.trim() === '') errors.username = 'Enter your username.';
	const code = f.code.trim().replace(/[ -]/g, '');
	if (code === '') errors.code = 'Enter a recovery code.';
	else if (code.length !== 12) errors.code = 'A recovery code has 12 characters.';
	const password = passwordProblem(f.password, 'Enter a new password.');
	if (password) errors.password = password;
	return errors;
}

export async function recover(f: RecoverFields): Promise<Me> {
	const { me } = await api<{ me: Me }>('POST', '/auth/recover', {
		username: f.username.trim(),
		recovery_code: f.code.trim(),
		new_password: f.password
	});
	setMe(me);
	return me;
}
