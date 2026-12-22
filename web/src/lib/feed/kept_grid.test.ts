import { afterEach, describe, expect, it } from 'vitest';
import type { Me } from '#lib/api/types.ts';
import { setMe } from '#lib/auth/session.svelte.ts';
import {
	forgetKeptGrid,
	keepGrid,
	keptGrid,
	listenAgain,
	profileAfterShare,
	type KeptGrid
} from './kept_grid.ts';
import { post } from './test-support.ts';
import { OwnTiles } from './own_tiles.svelte.ts';
import { gridFor } from './profile_grid.ts';

// The profile just left, kept for the way back: it belongs to the viewer it was fetched as, and a
// sign in or out, or a share that changed the author's first page, drops it.

const me = (id: string): Me =>
	({ user: { id, username: `u${id}`, display_name: '', avatar: null, is_private: false } }) as Me;

const keep = (viewer: string) =>
	keepGrid({
		name: 'ada',
		viewer,
		profile: {} as never,
		store: gridFor('1'),
		spacer: 0,
		tiles: new OwnTiles()
	});

afterEach(() => forgetKeptGrid());

describe('the kept profile grid', () => {
	it('comes back to the viewer it was fetched as', () => {
		keep('1');
		expect(keptGrid('ada', '1')).not.toBeNull();
		expect(keptGrid('bob', '1')).toBeNull();
	});

	it('is dropped for another viewer, and stays dropped', () => {
		keep('1');
		expect(keptGrid('ada', '2')).toBeNull();
		expect(keptGrid('ada', '1')).toBeNull();
		keep('1');
		expect(keptGrid('ada', undefined)).toBeNull();
	});

	it('is dropped by a sign in or out, and kept when the same account is updated', () => {
		setMe(me('1'));
		keep('1');
		setMe({ ...me('1'), bio: 'new' } as Me);
		expect(keptGrid('ada', '1')).not.toBeNull();
		setMe(me('2'));
		setMe(me('1'));
		expect(keptGrid('ada', '1')).toBeNull();
		keep('1');
		setMe(null);
		setMe(me('1'));
		expect(keptGrid('ada', '1')).toBeNull();
	});

	it('is dropped by a share, whose profile then reads its first page again', () => {
		keep('1');
		expect(profileAfterShare('ada')).toBe('/u/ada');
		expect(keptGrid('ada', '1')).toBeNull();
		keep('1');
		expect(profileAfterShare(undefined)).toBeNull();
		expect(keptGrid('ada', '1')).toBeNull();
	});
});

describe('the way back to a kept own profile', () => {
	const kept = (tiles: OwnTiles): KeptGrid => ({
		name: 'ada',
		viewer: '1',
		profile: { user: { id: '1' } } as never,
		store: gridFor('1'),
		spacer: 0,
		tiles
	});

	it('reads the first page again once when the kept grid holds any unpublished tile', () => {
		const failed = { ...post('8'), state: 'failed' as const, published_at: null };
		const waiting = { ...post('9'), state: 'processing' as const, published_at: null };
		const reads = (tiles: OwnTiles) => {
			const k = kept(tiles);
			let n = 0;
			k.store.readTiles = async () => void n++;
			const receive = () => {};
			listenAgain(k, receive);
			expect(k.store.onUnpublished).toBe(receive);
			return n;
		};
		expect(reads(new OwnTiles([failed]))).toBe(1);
		expect(reads(new OwnTiles([waiting]))).toBe(1);
		expect(reads(new OwnTiles())).toBe(0);
	});

	it("leaves another viewer's kept grid deaf: it has no tiles", () => {
		const k: KeptGrid = {
			name: 'ada',
			viewer: '2',
			profile: { user: { id: '1' } } as never,
			store: gridFor('1'),
			spacer: 0,
			tiles: new OwnTiles()
		};
		let n = 0;
		k.store.readTiles = async () => void n++;
		listenAgain(k, () => {});
		expect(k.store.onUnpublished).toBeNull();
		expect(n).toBe(0);
	});
});
