// A reported Instant in the moderators' console: its caption, author, time, state, and whether the
// reporter opened it, in the layout of the other targets, with the photo behind a button.
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { ModInstant, ModReport } from '#lib/mod/api.ts';
import { PhotoHold } from '#lib/mod/instant_photo.svelte.ts';
import Content from './Content.svelte';

const strip = (s: string): string => s.replace(/<!--.*?-->/g, '');
const report: ModReport = {
	id: '3',
	source: 'user_report',
	category: 'terms_harassment',
	explanation: '',
	target_type: 'instant',
	target_id: '8',
	target_url: null,
	message: null,
	created_at: '2026-12-01T10:00:00Z'
};
const instant = (over: Partial<ModInstant> = {}): ModInstant => ({
	id: '8',
	author_id: '5',
	author: { id: '5', username: 'ada_l', display_name: 'Ada', avatar: null, is_private: false },
	caption: 'look at this',
	state: 'deleted_by_author',
	created_at: '2026-12-01T09:00:00Z',
	width: 1080,
	height: 1350,
	held: true,
	reporters_opened: [{ opened_at: '2026-12-01T09:30:00Z' }],
	...over
});
const html = (target: ModInstant | null, photo: PhotoHold | null = null): string =>
	strip(render(Content, { props: { report, target, photo } }).body);

describe('a reported Instant', () => {
	it('shows its author, state, time, caption and the reporter opened it', () => {
		const out = html(instant());
		expect(out).toContain('Ada');
		expect(out).toContain('ada_l');
		expect(out).toContain('Deleted by the author');
		expect(out).toContain('look at this');
		expect(out).toContain('The reporter opened it');
		expect(out).toContain('2026-12-01T09:30:00Z');
		expect(out).toContain('Kept as evidence');
		expect(out).not.toContain('not there any more');
	});

	it('says the reporter did not open it, and a held author who is erased has no name', () => {
		const out = html(instant({ reporters_opened: [], author: null }));
		expect(out).toContain('The reporter did not open it.');
		expect(out).not.toContain('ada_l');
	});

	it('shows no picture until Show photo, then shows the one made from the answer', () => {
		const hold = new PhotoHold(
			{ content_type: 'image/jpeg', data: 'AAAA' },
			{ make: () => 'blob:shown', revoke: () => {} }
		);
		const before = html(instant(), hold);
		expect(before).not.toContain('<img');
		expect(before).toContain('Show photo');
		hold.show();
		const after = html(instant(), hold);
		expect(after).toContain('<img');
		expect(after).toContain('blob:shown');
		expect(after).toContain('Hide photo');
	});

	it('says the photo is not kept when the held file is gone', () => {
		const out = html(instant(), new PhotoHold(null));
		expect(out).toContain('The photo is not kept any more.');
		expect(out).not.toContain('Show photo');
	});

	it('never names the reporter', () => {
		expect(html(instant())).not.toMatch(/reporter_id|user_id/);
	});
});
