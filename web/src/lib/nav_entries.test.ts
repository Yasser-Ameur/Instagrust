import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { nav } from './nav.ts';
import { activeHref, barButtons, phoneTabs, shellNav } from './nav-filter.ts';

const viewer = (role: 'user' | 'moderator' | 'admin', username = 'ada') => ({ role, username });
const labels = (entries: { label: string }[]) => entries.map((e) => e.label);

describe('shell navigation entries', () => {
	it('shows a signed out visitor Home, Sign in and Sign up', () => {
		expect(shellNav(nav, null).map((e) => e.label)).toEqual(['Home', 'Sign in', 'Sign up']);
	});

	it('shows a signed in user the sidebar entries in order, each with an icon', () => {
		const entries = shellNav(nav, viewer('user'));
		expect(labels(entries)).toEqual([
			'Home',
			'Reels',
			'Search',
			'Notifications',
			'New post',
			'Profile'
		]);
		expect(entries.map((e) => e.href)).toEqual([
			'/',
			'/reels',
			'/search',
			'/notifications',
			'/new',
			'/u/ada'
		]);
		expect(entries.every((e) => typeof e.icon === 'string')).toBe(true);
		expect(entries.map((e) => e.self)).toEqual([false, false, false, false, false, true]);
	});

	it('keeps the signed in entries without any identity while the session is unconfirmed', () => {
		const entries = shellNav(nav, null, true);
		expect(labels(entries)).toEqual([
			'Home',
			'Reels',
			'Search',
			'Notifications',
			'New post',
			'Profile'
		]);
		// No username is known, so the profile entry links nowhere of its own.
		expect(entries.map((e) => e.href)).toEqual([
			'/',
			'/reels',
			'/search',
			'/notifications',
			'/new',
			null
		]);
		const items = [...nav, { href: '/mod', label: 'Moderation', minRole: 'moderator' as const }];
		expect(shellNav(items, null, true).map((e) => e.href)).not.toContain('/mod');
	});

	it('keeps sign out out of the bar: it lives on the own profile page', () => {
		const hrefs = shellNav(nav, viewer('admin')).map((e) => e.href);
		expect(hrefs).not.toContain('/logout');
		expect(hrefs).not.toContain('/login');
	});

	it('drops the profile entry when the username does not have the users table shape', () => {
		const entries = shellNav(nav, viewer('user', 'a/../admin'));
		expect(labels(entries)).not.toContain('Profile');
		expect(entries).toHaveLength(5);
	});

	it('gives stories and settings no entry: the tray on home and the More menu lead there', () => {
		const hrefs = shellNav(nav, viewer('user')).map((e) => e.href);
		expect(hrefs.filter((h) => h?.startsWith('/stories'))).toEqual([]);
		expect(hrefs.filter((h) => h?.startsWith('/settings'))).toEqual([]);
	});

	it('shows Moderation at /mod to moderators and admins only, after the profile', () => {
		const names = (v: ReturnType<typeof viewer> | null, unconfirmed = false) =>
			labels(shellNav(nav, v, unconfirmed));
		expect(names(viewer('user'))).not.toContain('Moderation');
		expect(names(null)).not.toContain('Moderation');
		expect(names(null, true)).not.toContain('Moderation');
		for (const role of ['moderator', 'admin'] as const) {
			const entries = shellNav(nav, viewer(role));
			expect(entries.map((e) => e.href)).toContain('/mod');
			expect(entries.at(-1)).toMatchObject({ href: '/mod', label: 'Moderation', self: false });
			expect(activeHref(entries, '/mod')).toBe('/mod');
			expect(activeHref(entries, '/mod/reports/7')).toBe('/mod');
		}
	});

	it('still hides a moderator entry from a user and shows it to a moderator', () => {
		const items = [...nav, { href: '/mod', label: 'Moderation', minRole: 'moderator' as const }];
		expect(shellNav(items, viewer('user')).map((e) => e.href)).not.toContain('/mod');
		expect(shellNav(items, viewer('moderator')).map((e) => e.href)).toContain('/mod');
	});
});

describe('the chat entry', () => {
	const on = { chat: true };

	it('shows only to a signed in user, and only when the server serves chat', () => {
		expect(labels(shellNav(nav, viewer('user')))).not.toContain('Chat');
		expect(labels(shellNav(nav, viewer('user'), false, { chat: false }))).not.toContain('Chat');
		expect(labels(shellNav(nav, null, false, on))).toEqual(['Home', 'Sign in', 'Sign up']);
	});

	it('sits third in the sidebar, after Reels, linked to /chat with an icon, when chat is on', () => {
		const entries = shellNav(nav, viewer('user'), false, on);
		expect(labels(entries)).toEqual([
			'Home',
			'Reels',
			'Chat',
			'Search',
			'Notifications',
			'New post',
			'Profile'
		]);
		expect(entries.find((e) => e.label === 'Chat')).toMatchObject({
			href: '/chat',
			icon: 'chat',
			self: false
		});
		expect(activeHref(entries, '/chat')).toBe('/chat');
		expect(activeHref(entries, '/chat/new')).toBe('/chat');
		expect(activeHref(entries, '/chat/42')).toBe('/chat');
	});

	it('shows in the unconfirmed shell too when chat is on, and the moderation entry stays last', () => {
		expect(labels(shellNav(nav, null, true, on))).toContain('Chat');
		expect(shellNav(nav, viewer('admin'), false, on).at(-1)?.label).toBe('Moderation');
	});
});

describe('what a phone shows', () => {
	const on = { chat: true };

	it('puts five tabs at the foot: Home, Reels, Chat in the centre, Search, Profile', () => {
		const entries = shellNav(nav, viewer('user'), false, on);
		expect(labels(phoneTabs(entries))).toEqual(['Home', 'Reels', 'Chat', 'Search', 'Profile']);
	});

	it('has no New post and no Notifications among the tabs', () => {
		const entries = shellNav(nav, viewer('moderator'), false, on);
		expect(labels(phoneTabs(entries))).not.toContain('New post');
		expect(labels(phoneTabs(entries))).not.toContain('Notifications');
		expect(labels(phoneTabs(entries))).not.toContain('Moderation');
	});

	it('holds four tabs where the server does not serve chat', () => {
		const entries = shellNav(nav, viewer('user'));
		expect(labels(phoneTabs(entries))).toEqual(['Home', 'Reels', 'Search', 'Profile']);
	});

	it('puts New post at the start of the top bar and Notifications at its end', () => {
		const entries = shellNav(nav, viewer('user'), false, on);
		expect(labels(barButtons(entries, 'start'))).toEqual(['New post']);
		expect(labels(barButtons(entries, 'end'))).toEqual(['Notifications']);
	});

	it('gives a moderator Moderation before Notifications at the end of the top bar', () => {
		const entries = shellNav(nav, viewer('admin'), false, on);
		expect(labels(barButtons(entries, 'end'))).toEqual(['Moderation', 'Notifications']);
	});
});

describe('the active entry', () => {
	const entries = shellNav(nav, viewer('user'));

	it.each([
		['/', '/'],
		['/search', '/search'],
		['/search/', '/search'],
		['/reels', '/reels'],
		['/new', '/new'],
		['/notifications', '/notifications'],
		['/u/ada', '/u/ada'],
		['/u/ada/followers', '/u/ada'],
		['/u/ada/following', '/u/ada']
	])('marks %s with %s', (path, href) => {
		expect(activeHref(entries, path)).toBe(href);
	});

	it.each(['/u/bob', '/u/adam', '/p/7310000000000001', '/settings/profile', '/searching'])(
		'marks nothing on %s',
		(path) => {
			expect(activeHref(entries, path)).toBeNull();
		}
	);
});

describe('the shell styles', () => {
	const layout = readFileSync(
		fileURLToPath(new URL('../routes/+layout.svelte', import.meta.url)),
		'utf8'
	);
	const rule = (query: string) => {
		const at = layout.indexOf(`@media ${query} {`);
		return at < 0 ? '' : layout.slice(at, layout.indexOf('\n\t}', at));
	};

	it('shows each entry by its one word, the same as its accessible name and its page', () => {
		// No shorter stand in: "Alerts" in the bar for a page called Notifications split the words.
		for (const item of nav) expect(item).not.toHaveProperty('short');
		expect(layout).not.toContain('barLabel');
		expect(labels(shellNav(nav, viewer('user')))).toContain('Notifications');
	});

	it('shows icons alone on a phone, the labels read but not shown', () => {
		const phone = rule('(max-width: 767.98px)');
		expect(phone).toMatch(/\.tabs \.label \{[^}]*clip-path: inset\(50%\)/);
	});

	it('lays the phone bar out as one column per tab', () => {
		const phone = rule('(max-width: 767.98px)');
		expect(phone).toMatch(
			/\.tabs ul \{[^}]*grid-auto-flow: column;[^}]*grid-auto-columns: minmax\(0, 1fr\);/
		);
		// Five columns of 64 px at 320 px, above the 44 px target.
		expect(phoneTabs(shellNav(nav, viewer('user'), false, { chat: true }))).toHaveLength(5);
	});

	it('holds the Chat cell for a signed in user until GET /meta has answered', () => {
		expect(layout).toMatch(/const chatPending = \$derived\(shell\.signedIn && !metaDone\);/);
		expect(layout).toMatch(/let metaDone = \$state\(keptMeta\(\) !== null\);/);
		expect(layout).toMatch(/meta = m;\s*metaDone = true;/);
		// Held for the cell of the own profile and no other: it sits right before it.
		expect(layout).toMatch(
			/\{#if chatPending && entry\.self\}\s*<li class="held" aria-hidden="true">/
		);
		expect(layout).toMatch(/\.held \{[^}]*min-inline-size: var\(--touch\);/);
		expect(layout.match(/class="held"/g)).toHaveLength(1);
	});

	it('marks the current entry by more than colour: bold with a filled icon, and aria-current', () => {
		expect(layout).toMatch(/\.tabs a\[aria-current='page'\] \{[^}]*font-weight: 700/);
		expect(layout).toContain('filled={active === entry.href}');
		expect(layout).toContain("aria-current={active === entry.href ? 'page' : undefined}");
	});

	it("shows the viewer's own photo as the profile tab, ringed while it is the current page", () => {
		expect(layout).toMatch(/<span class="photo" class:ring=\{active === entry\.href\}>/);
		expect(layout).toMatch(/\.photo\.ring \{[^}]*box-shadow: 0 0 0 2px var\(--text\)/);
	});

	it('collapses the sidebar to icons from 768 px and widens it with labels from 1024 px', () => {
		expect(layout).toContain('--side-w: 72px;');
		const wide = rule('(min-width: 1024px)');
		expect(wide).toContain('--side-w: 244px;');
		expect(wide).toMatch(/\.tabs \.label \{[^}]*position: static/);
	});
});
