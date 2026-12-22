// The account security routes the settings page calls (DESIGN 4.4.3). `password` is always the
// step up: the user's password, or null after a passkey step up on this session.

import { api } from '#lib/api/client.ts';
import type { Page, PasskeyView, SecurityEvent, SessionView } from '#lib/api/types.ts';

export function listPasskeys(): Promise<PasskeyView[]> {
	return api<PasskeyView[]>('GET', '/me/passkeys');
}

// The credential id is unpadded base64url, which needs no escaping in a path; it is escaped
// anyway, so an id of another shape cannot reach another route.
export function removePasskey(credentialId: string, password: string | null): Promise<void> {
	return api<void>('DELETE', `/me/passkeys/${encodeURIComponent(credentialId)}`, { password });
}

export function changePassword(current: string | null, next: string): Promise<void> {
	return api<void>('POST', '/me/password', { current_password: current, new_password: next });
}

export async function newRecoveryCodes(password: string | null): Promise<string[]> {
	const { recovery_codes } = await api<{ recovery_codes: string[] }>('POST', '/me/recovery-codes', {
		password
	});
	return recovery_codes;
}

export function listSessions(): Promise<SessionView[]> {
	return api<SessionView[]>('GET', '/me/sessions');
}

export function endSession(id: string): Promise<void> {
	return api<void>('DELETE', `/me/sessions/${encodeURIComponent(id)}`);
}

export function securityEvents(cursor: string | null, limit = 20): Promise<Page<SecurityEvent>> {
	const query = new URLSearchParams({ limit: String(limit) });
	if (cursor !== null) query.set('cursor', cursor);
	return api<Page<SecurityEvent>>('GET', `/me/security-events?${query}`);
}
