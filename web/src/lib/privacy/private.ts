// The private account switch of DESIGN 4.4.3: PATCH /me with `settings.is_private`. An account
// under 18 is private by default and the switch shows that with its reason (PRD section 6), so it
// is locked for them here; the server's own rule is the one that holds.

import { updateMe } from '#lib/auth/session.svelte.ts';
import { safetyMessage } from '#lib/safety/messages.ts';
import { PRIVACY_TEXT } from '#lib/safety/sentences.ts';

export type Update = (patch: {
	settings: { is_private: boolean } | { hide_notes: boolean };
}) => Promise<unknown>;

export const privateWords = (isPrivate: boolean): string =>
	isPrivate ? PRIVACY_TEXT.on : PRIVACY_TEXT.off;

export const switchLocked = (isMinor: boolean): boolean => isMinor;

export async function changeHideNotes(
	next: boolean,
	update: Update = updateMe
): Promise<{ ok: true; words: string } | { ok: false; words: string }> {
	try {
		await update({ settings: { hide_notes: next } });
		return { ok: true, words: next ? PRIVACY_TEXT.notesHidden : PRIVACY_TEXT.notesShown };
	} catch (e) {
		return { ok: false, words: safetyMessage({}, e) };
	}
}

export async function changePrivate(
	next: boolean,
	update: Update = updateMe
): Promise<{ ok: true; words: string } | { ok: false; words: string }> {
	try {
		await update({ settings: { is_private: next } });
		return { ok: true, words: next ? PRIVACY_TEXT.savedOn : PRIVACY_TEXT.savedOff };
	} catch (e) {
		return { ok: false, words: safetyMessage({}, e) };
	}
}
