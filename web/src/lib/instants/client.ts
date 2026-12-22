// The calls of the Instants screens. An Instant's answers are about one viewer at one moment, so
// the server marks them no-store; nothing here keeps a photo anywhere but in the one object URL
// the viewer makes and revokes.
import { api } from '#lib/api/client.ts';
import type { Id, MediaView, Page, Timestamp, UserBrief } from '#lib/api/types.ts';

// An unopened Instant: who sent it and when. Nothing of the photo.
export type Tile = { id: Id; author: UserBrief; created_at: Timestamp; expires_at: Timestamp };

// The author of an Instant the reader opened: what the page shows when the tray no longer lists it.
export type Known = { id: Id; author: UserBrief };

// The answer of an open: the caption and the photo's bytes in base 64, once.
export type Opened = {
	id: Id;
	caption: string;
	content_type: string;
	width: number;
	height: number;
	data: string;
};

// A removed Instant, like a deleted one, is not in the author's archive at all.
export type OwnState = 'sent' | 'expired' | 'unsent';

export type OwnInstant = {
	id: Id;
	caption: string;
	state: OwnState;
	created_at: Timestamp;
	expires_at: Timestamp;
	opened_count: number;
	reaction_count: number;
	media: MediaView | null;
};

export type OpenRow = { user: UserBrief; opened_at: Timestamp; reaction: string | null };

export type InstantDetail = OwnInstant & { opens: OpenRow[]; opens_truncated: boolean };

const enc = encodeURIComponent;

export async function loadTray(signal?: AbortSignal): Promise<Tile[]> {
	return (await api<{ items: Tile[] }>('GET', '/instants', undefined, { signal })).items;
}

export function openInstant(id: Id): Promise<Opened> {
	return api<Opened>('POST', `/instants/${enc(id)}/open`, {});
}

// Who sent an Instant this reader has opened, so the page can show its opened state again after a
// reload. Anything else, an unopened Instant included, is the same not found as one that is gone.
export function loadKnown(id: Id): Promise<Known> {
	return api<Known>('GET', `/instants/${enc(id)}`);
}

export async function react(id: Id, emoji: string): Promise<void> {
	await api<void>('PUT', `/instants/${enc(id)}/reaction`, { emoji });
}

export async function sendInstant(mediaId: Id, caption: string): Promise<{ id: Id }> {
	return api<{ id: Id }>('POST', '/me/instants', { media_id: mediaId, caption });
}

export function loadArchive(cursor: string | null): Promise<Page<OwnInstant>> {
	const q = cursor ? `?cursor=${enc(cursor)}` : '';
	return api<Page<OwnInstant>>('GET', `/me/instants${q}`);
}

export function loadDetail(id: Id): Promise<InstantDetail> {
	return api<InstantDetail>('GET', `/me/instants/${enc(id)}`);
}

export async function unsend(id: Id): Promise<void> {
	await api<void>('POST', `/me/instants/${enc(id)}/unsend`, {});
}

export async function erase(id: Id): Promise<void> {
	await api<void>('DELETE', `/me/instants/${enc(id)}`);
}

// The setting, and what the sender may still send: how many Instants of the 30 in 24 hours are
// left, and, when none is, in how many seconds one is.
export type Settings = { hidden: boolean; sends_left: number; next_send_s: number | null };

export function loadHidden(): Promise<Settings> {
	return api<Settings>('GET', '/me/instants/settings');
}

// The author's own photo from the archive: the bytes in base 64, once, never kept anywhere that
// outlives the page showing it. Whatever the server answers is no-store.
export type OwnPhoto = Opened;

export function loadOwnPhoto(id: Id): Promise<OwnPhoto> {
	return api<OwnPhoto>('GET', `/me/instants/${enc(id)}/photo`);
}

export function saveHidden(hidden: boolean): Promise<{ hidden: boolean }> {
	return api<{ hidden: boolean }>('PUT', '/me/instants/settings', { hidden });
}

// The photo of an open as an object URL, to be revoked when the viewer closes.
export function photoUrl(o: Opened): string {
	const bin = atob(o.data);
	const bytes = new Uint8Array(bin.length);
	for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
	return URL.createObjectURL(new Blob([bytes], { type: o.content_type }));
}
