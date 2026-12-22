// The notifications page rendered with the page's real code and a poll that already holds a list.
import { readFileSync } from 'node:fs';
import { afterAll, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Notification } from '#lib/api/types.ts';

const NOW = Date.parse('2026-12-11T12:00:00Z');

const like: Notification = {
	id: '1',
	kind: 'like',
	actor: { id: '2', username: 'ada', display_name: 'Ada', avatar: null, is_private: false },
	post_id: '3',
	comment_id: null,
	statement_id: null,
	report_id: null,
	created_at: '2026-12-11T11:55:00Z',
	read: true
};

vi.mock('#lib/feed/notifications.ts', async (actual) => ({
	...(await actual<typeof import('#lib/feed/notifications.ts')>()),
	NotificationsPoll: class {
		snapshot = {
			items: [like],
			loaded: true,
			failure: null,
			hasOlder: false,
			loadingOlder: false,
			full: false
		};
		subscribe = () => () => {};
		start() {}
		stop() {}
	}
}));

vi.useFakeTimers({ now: NOW, toFake: ['Date'] });
// Modules that start work when they find a browser are loaded first, so they find none.
await import('#lib/post_time.svelte.ts');
await import('#lib/feed/notifications.ts');
// The page hands the document and the window to its poll, which this one does not use.
vi.stubGlobal('document', {});
vi.stubGlobal('window', {});
afterAll(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const { default: NotificationsPage } =
	await import('../../routes/(app)/notifications/+page.svelte');

describe('the notifications page', () => {
	it('says how old each notification is, with the full date and time as its title', () => {
		const html = render(NotificationsPage, { props: {} }).body;
		const time = /<time([^>]*)>([^<]*)<\/time>/.exec(html);
		expect(time?.[2]).toBe('5 min');
		expect(time?.[1]).toContain('datetime="2026-12-11T11:55:00Z"');
		expect(time?.[1]).toMatch(/title="[^"]*2026[^"]*"/);
	});

	it('sets the name, the sentence and the time as one run of text, then the right column', () => {
		const html = render(NotificationsPage, { props: {} })
			.body.replace(/<!--.*?-->/g, '')
			.replace(/\s+/g, ' ');
		expect(html).toMatch(
			/<a [^>]*class="what[^"]*"[^>]*><span class="line[^"]*"> ?<bdi class="actor[^"]*">ada<\/bdi> [^<]*<time [^>]*>5 min<\/time><\/span><\/a> <span class="end[^"]*">/
		);
	});

	it('keeps one right column of one width on every row, with a 32 px button of a 44 px hit area', () => {
		const page = readFileSync(
			new URL('../../routes/(app)/notifications/+page.svelte', import.meta.url),
			'utf8'
		);
		expect(page).toMatch(/\.end \{[^}]*flex: none;[^}]*inline-size: 88px/);
		expect(page).toMatch(
			/\.end :global\(\.follow-button\) \{[^}]*min-block-size: 32px;[^}]*font-size: var\(--text-chrome\);[^}]*font-weight: 600/
		);
		expect(page).toMatch(/\.end :global\(\.follow-button\)::after \{\s*inset: -6px 0;/);
		expect(page).not.toMatch(/a\.what \{[^}]*flex-wrap/);
		expect(page).toMatch(/time \{[^}]*color: var\(--text-muted\);[^}]*white-space: nowrap/);
	});
});
