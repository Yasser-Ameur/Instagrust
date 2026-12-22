// What the chat screens need from the code that talks to the server, loaded with the chat and not
// before: the sentence for a failure, a lookup by username, and the facts of a chat refusal.
import { api, ApiFailure } from '#lib/api/client.ts';
import { GENERIC } from '#lib/auth/errors.ts';
import type { Profile } from '#lib/api/types.ts';
import { ChatError, chatSentence, groupSentence, memberSentence } from './warnings.ts';

export { chatSentence, groupSentence, memberSentence };

// The sentence of a failure no screen knows more about.
export const generic = GENERIC;

export type Refusal = { kind: string; users: string[]; reasons: string[] };

export function refusal(e: unknown): Refusal | null {
	return e instanceof ChatError ? { kind: e.kind, users: e.users, reasons: e.reasons } : null;
}

export function notFound(e: unknown): boolean {
	return e instanceof ApiFailure && e.status === 404;
}

export async function lookup(name: string): Promise<{ id: string; name: string }> {
	const p = await api<Profile>('GET', `/users/by-username/${encodeURIComponent(name)}`);
	return { id: p.user.id, name: p.user.display_name || p.user.username };
}

export async function sessionState(): Promise<'signed_out' | 'pending_deletion' | 'ok'> {
	try {
		const me = await api<{ pending_deletion_at?: string | null }>('GET', '/me');
		return me?.pending_deletion_at ? 'pending_deletion' : 'ok';
	} catch (e) {
		return e instanceof ApiFailure && e.status === 401 ? 'signed_out' : 'ok';
	}
}
