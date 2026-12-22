// The viewer: the photo is asked for once, the screen says Opened afterwards, and the photo is
// hidden while the page is out of view and forgotten when the view ends.
import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Opened } from './client.ts';
import { Viewer, type ViewerApi } from './viewer.svelte.ts';
import { WORDS } from './words.ts';

const photo: Opened = {
	id: '7',
	caption: 'hello',
	content_type: 'image/jpeg',
	width: 4,
	height: 4,
	data: 'AAAA'
};

function viewer(open: ViewerApi['open']) {
	const revoked: string[] = [];
	const api: ViewerApi = {
		open,
		url: () => 'blob:photo',
		revoke: (u) => revoked.push(u),
		sentence: (e) => (e instanceof ApiFailure && e.code === 'not_found' ? WORDS.gone : 'other')
	};
	return { v: new Viewer('7', api), revoked };
}

describe('opening', () => {
	it('asks the server once, however often it is tapped, and says Opened after', async () => {
		const open = vi.fn(async () => photo);
		const { v } = viewer(open);
		v.listed(true);
		await Promise.all([v.open(), v.open()]);
		expect(v.phase).toBe('viewing');
		expect(v.url).toBe('blob:photo');
		expect(v.caption).toBe('hello');
		v.close();
		expect(v.phase).toBe('opened');
		await v.open();
		expect(open).toHaveBeenCalledTimes(1);
		expect(v.phase).toBe('opened');
	});

	it('forgets the photo when the view ends', async () => {
		const { v, revoked } = viewer(async () => photo);
		v.listed(true);
		await v.open();
		v.close();
		expect(revoked).toEqual(['blob:photo']);
		expect(v.url).toBe('');
		expect(v.caption).toBe('');
	});

	it('does not open an Instant the tray did not list', async () => {
		const open = vi.fn(async () => photo);
		const { v } = viewer(open);
		v.listed(false);
		await v.open();
		expect(open).not.toHaveBeenCalled();
		expect(v.phase).toBe('gone');
		expect(v.failure).toBe(WORDS.gone);
	});

	it('does not open before the tray was read', async () => {
		const open = vi.fn(async () => photo);
		const { v } = viewer(open);
		await v.open();
		expect(open).not.toHaveBeenCalled();
		expect(v.phase).toBe('loading');
	});

	it('ends as gone, with no retry, when the server refuses the second open', async () => {
		const refuse = vi.fn(async () => {
			throw new ApiFailure('not_found', 404, 'no such instant');
		});
		const { v } = viewer(refuse);
		v.listed(true);
		await v.open();
		expect(v.phase).toBe('gone');
		expect(v.failure).toBe(WORDS.gone);
		await v.open();
		expect(refuse).toHaveBeenCalledTimes(1);
	});
});

describe('the page out of view', () => {
	it('hides the photo while away and shows it again when back', async () => {
		const { v } = viewer(async () => photo);
		v.listed(true);
		await v.open();
		expect(v.away).toBe(false);
		v.visible(false);
		expect(v.away).toBe(true);
		v.visible(true);
		expect(v.away).toBe(false);
	});
});

describe('a failed open', () => {
	// Only a 404 or a 503 says the server settled it: the Instant is not there, or the photo could
	// not be sent after the open was recorded. Anything else may not have reached the server, so
	// the reader may try again, and is told it may already have counted.
	it.each([
		['404', new ApiFailure('not_found', 404, 'no such instant'), 'gone'],
		[
			'503',
			new ApiFailure('unavailable', 503, 'the photo could not be read: counts as opened'),
			'gone'
		]
	])('ends as gone on a %s', async (_name, error, phase) => {
		const { v } = viewer(async () => {
			throw error;
		});
		v.listed(true);
		await v.open();
		expect(v.phase).toBe(phase);
	});

	it.each([
		['429', new ApiFailure('rate_limited', 429, 'slow down')],
		['a network error', new ApiFailure('unavailable', 0, 'the server could not be reached: down')],
		['a plain throw', new TypeError('Failed to fetch')]
	])('goes back to ready on %s and says it may have counted', async (_name, error) => {
		const open = vi
			.fn<ViewerApi['open']>()
			.mockRejectedValueOnce(error)
			.mockResolvedValueOnce(photo);
		const { v } = viewer(open);
		v.listed(true);
		await v.open();
		expect(v.phase).toBe('ready');
		expect(v.failure).toContain(WORDS.mayHaveCounted);
		await v.open();
		expect(v.phase).toBe('viewing');
		expect(v.failure).toBe('');
	});
});

describe('the back and forward cache', () => {
	it('closes the viewer and drops the bytes when the page is hidden', async () => {
		const { v, revoked } = viewer(async () => photo);
		v.listed(true);
		await v.open();
		v.pageHidden();
		expect(revoked).toEqual(['blob:photo']);
		expect([v.phase, v.url, v.caption]).toEqual(['opened', '', '']);
	});

	it('shows Opened, never the photo, when the page is restored from the cache', async () => {
		const open = vi.fn(async () => photo);
		const { v } = viewer(open);
		v.listed(true);
		await v.open();
		v.pageHidden();
		v.pageShown(true);
		expect([v.phase, v.url]).toEqual(['opened', '']);
		await v.open();
		expect(open).toHaveBeenCalledTimes(1);
	});

	it('shows Opened for a page that was only waiting, when it is restored after an open', async () => {
		const { v } = viewer(async () => photo);
		v.listed(true);
		await v.open();
		v.pageHidden();
		v.pageShown(false);
		expect(v.phase).toBe('opened');
	});

	it('leaves a page that was never opened as it was', () => {
		const { v } = viewer(async () => photo);
		v.listed(true);
		v.pageHidden();
		v.pageShown(true);
		expect(v.phase).toBe('ready');
	});
});
