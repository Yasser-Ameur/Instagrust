// The notes tray on the chat inbox does not wait for the chat to open: an account whose browser is
// not a chat device reads and leaves notes all the same, above the sentence that says so.
import { describe, expect, it, vi } from 'vitest';
import { createRawSnippet } from 'svelte';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';

const here = { url: new URL('http://localhost/chat') };
vi.mock('$app/state', () => ({ page: here }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { user } = await import('#lib/feed/test-support.ts');
const { chatState } = await import('#lib/chat/controller.svelte.ts');
const { default: Layout } = await import('./+layout.svelte');

const account = {
	user: user('1', 'ada'),
	role: 'user',
	is_minor: false,
	settings: {
		feed_mode_default: 'chronological',
		reels_mode_default: 'popular',
		is_private: false,
		show_activity: true,
		hide_notes: false
	},
	bio: '',
	pending_deletion_at: null,
	has_password: true,
	security_events_since_last_seen: 0
} as Me;

const children = createRawSnippet(() => ({ render: () => '<p>the inbox</p>' }));
function layoutAt(path: string, status: 'no_device' | 'ready' | 'failed'): string {
	setMe(account);
	here.url = new URL(`http://localhost${path}`);
	chatState.status = status;
	chatState.userId = '1';
	chatState.message = 'This browser is not set up for chats yet.';
	return render(Layout, { props: { children } }).body.replace(/<!--.*?-->/g, '');
}

describe('the chat layout and the notes tray', () => {
	it('shows the tray above the device sentence on the inbox of an account with no chat device', () => {
		const html = layoutAt('/chat', 'no_device');
		expect(html).toContain('aria-labelledby="notes-title"');
		expect(html).toContain('This browser is not set up for chats yet.');
		expect(html).toContain('Device settings');
		expect(html.indexOf('notes-title')).toBeLessThan(html.indexOf('Device settings'));
	});

	it('shows it when the chat failed to open too', () => {
		expect(layoutAt('/chat', 'failed')).toContain('aria-labelledby="notes-title"');
	});

	it('leaves the tray to the inbox page once the chat is open', () => {
		const html = layoutAt('/chat', 'ready');
		expect(html).toContain('the inbox');
		expect(html).not.toContain('notes-title');
	});

	it('shows no tray on the other chat screens', () => {
		for (const path of ['/chat/new', '/chat/42', '/chat/new/group']) {
			expect(layoutAt(path, 'no_device'), path).not.toContain('notes-title');
		}
	});
});
