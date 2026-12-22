// The passkey ceremonies with the server (DESIGN 4.4.3): each is a start that answers the options
// and a `challenge_id`, the browser's prompt, and a finish that sends the answer back. A prompt
// the user cancels sends no finish.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { Me } from '#lib/api/types.ts';
import { setMe } from '#lib/auth/session.svelte.ts';
import {
	PasskeyUnsupported,
	createCredential,
	getAssertion,
	passkeySupported,
	type WebAuthnHost
} from './webauthn.ts';

type Started = { challenge_id: string; options: Record<string, unknown> };

const defaultHost = (): WebAuthnHost => globalThis as unknown as WebAuthnHost;

// Signs in with a discoverable passkey: the authenticator offers the passkeys it holds for this
// site, and the answer names the account. Sets the signed in user.
export async function passkeySignIn(win: WebAuthnHost = defaultHost()): Promise<Me> {
	if (!passkeySupported(win)) throw new PasskeyUnsupported();
	const start = await api<Started>('POST', '/auth/login/passkey/start', {});
	const credential = await getAssertion(start.options, win);
	const { me } = await api<{ me: Me }>('POST', '/auth/login/passkey/finish', {
		challenge_id: start.challenge_id,
		credential
	});
	setMe(me);
	return me;
}

// The step up start answered 404: the user has no passkey.
export class NoPasskey extends Error {
	constructor() {
		super('the account has no passkey');
		this.name = 'NoPasskey';
	}
}

// A passkey assertion on this session, which counts as step up for 10 minutes (DESIGN 4.4.3).
export async function passkeyStepUp(win: WebAuthnHost = defaultHost()): Promise<void> {
	if (!passkeySupported(win)) throw new PasskeyUnsupported();
	const start = await api<Started>('POST', '/me/step-up/passkey/start', {}).catch((e: unknown) => {
		throw e instanceof ApiFailure && e.code === 'not_found' ? new NoPasskey() : e;
	});
	const credential = await getAssertion(start.options, win);
	await api<void>('POST', '/me/step-up/passkey/finish', {
		challenge_id: start.challenge_id,
		credential
	});
}

// Adds a passkey to the signed in account. `password` is the step up, or null after a passkey
// step up on this session.
export async function addPasskey(
	name: string,
	password: string | null,
	win: WebAuthnHost = defaultHost()
): Promise<void> {
	if (!passkeySupported(win)) throw new PasskeyUnsupported();
	const start = await api<Started>('POST', '/me/passkeys/start', { name, password });
	const credential = await createCredential(start.options, win);
	await api<void>('POST', '/me/passkeys/finish', { challenge_id: start.challenge_id, credential });
}
