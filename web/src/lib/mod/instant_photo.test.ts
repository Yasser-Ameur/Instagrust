// The moderator's copy of a reported Instant's photo lives only while the report is open.
import { describe, expect, it } from 'vitest';
import { PhotoHold, type Urls } from './instant_photo.svelte.ts';

function urls() {
	const made: string[] = [];
	const revoked: string[] = [];
	const u: Urls = {
		make: (bytes, type) => {
			made.push(`${type}:${bytes.length}`);
			return `blob:${made.length}`;
		},
		revoke: (url) => revoked.push(url)
	};
	return { u, made, revoked };
}

describe('the photo of a reported Instant', () => {
	it('makes no picture until it is shown, and one only', () => {
		const { u, made } = urls();
		const hold = new PhotoHold({ content_type: 'image/jpeg', data: 'AAAA' }, u);
		expect([hold.has, hold.url, made.length]).toEqual([true, '', 0]);
		hold.show();
		hold.show();
		expect([hold.url, made]).toEqual(['blob:1', ['image/jpeg:3']]);
	});

	it('revokes the picture when hidden and shows it again from the same bytes', () => {
		const { u, revoked } = urls();
		const hold = new PhotoHold({ content_type: 'image/jpeg', data: 'AAAA' }, u);
		hold.show();
		hold.hide();
		expect([hold.url, revoked]).toEqual(['', ['blob:1']]);
		hold.show();
		expect(hold.url).toBe('blob:2');
	});

	it('drops the picture and the bytes when the moderator leaves the report', () => {
		const { u, revoked, made } = urls();
		const hold = new PhotoHold({ content_type: 'image/jpeg', data: 'AAAA' }, u);
		hold.show();
		hold.drop();
		expect([hold.url, hold.has, revoked]).toEqual(['', false, ['blob:1']]);
		hold.show();
		expect(made).toHaveLength(1);
		expect(hold.url).toBe('');
	});

	it('has nothing to show for a held Instant whose file is gone', () => {
		const hold = new PhotoHold(null, urls().u);
		hold.show();
		expect([hold.has, hold.url]).toEqual([false, '']);
	});
});
