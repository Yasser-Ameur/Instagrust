// The four privacy routes (DESIGN 4.4.3, "Privacy"). The export link in an answer is the
// server's own address of the archive: the page links it and never builds a file itself.

import { api } from '#lib/api/client.ts';
import type { Me } from '#lib/api/types.ts';

export type ExportView = {
	state: 'queued' | 'ready' | 'failed' | 'expired';
	download_url: string | null;
	expires_at: string | null;
};

export function requestExport(): Promise<{ export_id: string; state: 'queued' }> {
	return api('POST', '/me/export', {});
}

// The id is escaped, so an id of another shape cannot reach another route.
export function readExport(id: string): Promise<ExportView> {
	return api('GET', `/me/export/${encodeURIComponent(id)}`);
}

// `password` is the step up: the user's password, or null after a passkey step up on this session.
// The server ends every session of the account when it answers, and clears the cookie.
export function requestDeletion(
	confirmUsername: string,
	password: string | null
): Promise<{ purge_at: string }> {
	return api('DELETE', '/me', { confirm_username: confirmUsername, password });
}

export function restoreAccount(): Promise<Me> {
	return api('POST', '/me/restore', {});
}
