// The last profile left with its grid, kept in memory so the way back finds the tile it left, as
// the home feed does. It belongs to the viewer it was fetched as: another viewer, a sign in or out
// (setMe) and a share that changed the author's first page drop it.
import type { Profile } from '#lib/api/types.ts';
import type { OwnTiles } from './own_tiles.svelte.ts';
import type { GridStore } from './profile_grid.ts';

export type KeptGrid = {
	name: string;
	viewer: string;
	profile: Profile;
	store: GridStore;
	spacer: number;
	tiles: OwnTiles;
};

// One profile only: the one just left.
let kept: KeptGrid | null = null;

export function keepGrid(grid: KeptGrid): void {
	kept = grid;
}

// The kept grid when it belongs to this username and was fetched as this viewer; a grid of another
// viewer is dropped.
export function keptGrid(name: string, viewer: string | undefined): KeptGrid | null {
	if (kept && kept.viewer !== viewer) forgetKeptGrid();
	return kept?.name === name ? kept : null;
}

export function forgetKeptGrid(): void {
	kept?.store.abort();
	kept = null;
}

// Where Share lands: the author's profile, which must read its first page again to show the new
// post, so the kept grid goes. Null without a username (the home page then).
export function profileAfterShare(username: string | undefined): string | null {
	forgetKeptGrid();
	return username ? `/u/${encodeURIComponent(username)}` : null;
}

// The page that came back to a kept own profile hears the grid's first pages with `receive`, and
// with any unpublished tile kept reads the first page again once: a tile may have been deleted or
// published elsewhere meanwhile. Another viewer's kept grid has no tiles to hear.
export function listenAgain(k: KeptGrid, receive: GridStore['onUnpublished']): void {
	if (k.viewer !== k.profile.user.id) return;
	k.store.onUnpublished = receive;
	if (k.tiles.posts.length > 0) void k.store.readTiles();
}
