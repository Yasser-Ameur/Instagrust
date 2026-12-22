import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { user } from '#lib/feed/test-support.ts';
import NoteSheet from '#lib/components/NoteSheet.svelte';
import type { Note } from '#lib/notes/notes.ts';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

const note: Note = {
	id: '5',
	author: user('2', 'bob'),
	text: 'Out for a run',
	created_at: new Date(Date.now() - 3_600_000).toISOString(),
	expires_at: new Date(Date.now() + 23 * 3_600_000).toISOString(),
	liked: false,
	mine: false
};
const strip = (html: string): string => html.replace(/<!--.*?-->/g, '');
const noop = (): void => {};
const sheet = (device: boolean | undefined) =>
	strip(
		render(NoteSheet, {
			props: { note, chat: true, device, onclose: noop, onchanged: noop, oncompose: noop }
		}).body
	);

describe('replying to a note from a browser that is not set up for chats', () => {
	it('offers Reply as before when the browser is a device', () => {
		for (const html of [sheet(true), sheet(undefined)]) {
			expect(html).toMatch(/<button[^>]*>Reply<\/button>/);
			expect(html).not.toContain('Replying needs');
		}
	});

	it('says replying needs this browser set up for chats and links to the device settings', () => {
		const html = sheet(false);
		expect(html).toContain('Replying needs this browser set up for chats.');
		expect(html).toMatch(/<a[^>]*href="\/settings\/devices"[^>]*>Device settings<\/a>/);
		expect(html).not.toMatch(/<button[^>]*>Reply<\/button>/);
		expect(html).toContain('Like');
	});
});
