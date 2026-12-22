// The comment box: a borderless field and a Post text button that is enabled only with text.
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import CommentBox from './CommentBox.svelte';
import { commentTooLong } from '#lib/events/comments.ts';

describe('CommentBox', () => {
	const html = render(CommentBox, { props: { postId: '5', onposted: () => {} } }).body;

	it('starts empty with Post disabled and the field named', () => {
		expect(html).toMatch(/<button[^>]*type="submit"[^>]*disabled/);
		expect(html).toMatch(/<label[^>]*>Add a comment<\/label>/);
		expect(html).toMatch(/placeholder="Add a comment"/);
	});

	it('the length rule that disables Post: 2,200 characters are fine, one more is not', () => {
		expect(commentTooLong('a'.repeat(2200))).toBe(false);
		expect(commentTooLong('a'.repeat(2201))).toBe(true);
	});
});
