// The app shell rendered with its real code: which chrome a browser whose session is unconfirmed
// (signed in, server out of reach) gets on the app pages and on the sign in and sign up pages.
import { readFileSync } from 'node:fs';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { compile } from 'svelte/compiler';
import { createRawSnippet } from 'svelte';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';

const here = { url: new URL('http://localhost/') };

vi.mock('$app/state', () => ({ page: here }));
vi.mock('$app/navigation', () => ({
	goto: async () => {},
	beforeNavigate: () => {},
	afterNavigate: () => {}
}));
vi.mock('$app/paths', () => ({ resolve: (p: string) => (p === '/(app)' ? '/' : p) }));

const { setMe, unconfirmed } = await import('#lib/auth/session.svelte.ts');
const { PROFILE_UNAVAILABLE } = await import('./offline_profile.ts');

// The shell measures the window and the screen as it starts; these hold still.
class Element {}
for (const name of [
	'Node',
	'HTMLElement',
	'HTMLInputElement',
	'HTMLSelectElement',
	'HTMLTextAreaElement'
]) {
	vi.stubGlobal(name, Element);
}
const listening = { addEventListener() {}, removeEventListener() {} };
vi.stubGlobal('document', {
	...listening,
	activeElement: null,
	getElementById: () => null,
	documentElement: { classList: { toggle() {} }, style: { setProperty() {} } }
});
vi.stubGlobal('window', { ...listening, innerWidth: 390, innerHeight: 844 });
vi.stubGlobal('screen', { width: 390, height: 844 });

const { default: Shell } = await import('../routes/+layout.svelte');

const children = createRawSnippet(() => ({ render: () => '<p>page</p>' }));
function shellAt(path: string) {
	here.url = new URL(`http://localhost${path}`);
	const html = render(Shell, { props: { children } }).body;
	// The tabs, up to the More menu that follows them in the same bar.
	const tabs =
		/<nav aria-label="Main" class="tabs[^"]*">([\s\S]*?)<div class="foot[^"]*"/.exec(html)?.[1] ??
		null;
	const header = /<header[\s\S]*?<\/header>/.exec(html)?.[0] ?? '';
	const labels = (part: string) =>
		[...part.matchAll(/<(?:a|button)\b[^>]*>([\s\S]*?)<\/(?:a|button)>/g)].map((m) =>
			m[1]
				.replace(/<svg[\s\S]*?<\/svg>/g, '')
				.replace(/<span[^>]*aria-hidden="true"[^>]*>[\s\S]*?<\/span>/g, '')
				.replace(/<[^>]+>/g, '')
				.trim()
		);
	return { html, tabs: tabs === null ? null : labels(tabs), header: labels(header) };
}

beforeEach(() => {
	setMe(null);
	unconfirmed.value = true;
});

describe('the shell of an unconfirmed session', () => {
	it('keeps the signed in bar on the app pages, with no identity and no Sign in', () => {
		const shell = shellAt('/');
		// Chat waits for GET /meta, so four tabs show; New post and Notifications are in the top bar.
		expect(shell.tabs).toEqual(['Home', 'Reels', 'Search', 'Profile']);
		expect(shell.header).toEqual(['New post', __PRODUCT_NAME__, 'Notifications']);
		expect(shell.html).toMatch(/class="app[^"]* signed-in"/);
	});

	it('shows Profile as unavailable, with the reason in its description, and a live region', () => {
		const { html } = shellAt('/');
		const button = /<button type="button"[^>]*>/.exec(html)?.[0] ?? '';
		expect(button).toContain('aria-disabled="true"');
		const described = /aria-describedby="([^"]+)"/.exec(button)?.[1];
		expect(described).toBeTruthy();
		const reason = new RegExp(`id="${described}"[^>]*>([^<]+)<`).exec(html)?.[1];
		expect(reason).toBe(PROFILE_UNAVAILABLE);
		expect(html).toMatch(/role="status"/);
	});

	it('dims the unavailable Profile entry', () => {
		const css = compile(
			readFileSync(new URL('../routes/+layout.svelte', import.meta.url), 'utf8'),
			{
				generate: 'client',
				filename: '+layout.svelte'
			}
		).css?.code;
		expect(css).toMatch(/\.tabs[^{]* button\[aria-disabled='true'\][^{]*\{\s*opacity: 0\.6;/);
	});

	it('sets the Profile button in the weight of the links it turns into, so its width holds', () => {
		const css = compile(
			readFileSync(new URL('../routes/+layout.svelte', import.meta.url), 'utf8'),
			{ generate: 'client', filename: '+layout.svelte' }
		).css?.code;
		const rule = /\.tabs[^{,]* button[^{,[]*\{([^}]*)\}/.exec(css ?? '')?.[1] ?? '';
		expect(rule).toMatch(/font: inherit;\s*font-weight: 500;/);
	});

	for (const path of ['/login', '/signup']) {
		it(`leaves ${path} its own header, with no signed in bar`, () => {
			const shell = shellAt(path);
			expect(shell.tabs).toBeNull();
			expect(shell.header).toEqual([__PRODUCT_NAME__, 'Home', 'Sign in', 'Sign up']);
			expect(shell.html).not.toContain('signed-in');
		});
	}
});

describe('the shell of a confirmed session', () => {
	it('labels the own profile Profile, with the username as its description', () => {
		setMe({
			user: { id: '9', username: 'ada', display_name: 'Ada', avatar: null, is_private: false },
			role: 'user'
		} as Me);
		unconfirmed.value = false;
		const shell = shellAt('/');
		expect(shell.tabs).toEqual(['Home', 'Reels', 'Search', 'Profile']);
		expect(shell.html).toMatch(/<a href="\/u\/ada"[^>]* title="ada"/);
	});

	it('puts a title on the own profile link and on no other link', () => {
		setMe({
			user: { id: '9', username: 'ada', display_name: 'Ada', avatar: null, is_private: false },
			role: 'user'
		} as Me);
		unconfirmed.value = false;
		const links = shellAt('/').html.match(/<a [^>]*>/g) ?? [];
		expect(links.length).toBeGreaterThan(5);
		expect(links.filter((a) => / title="/.test(a))).toEqual([
			expect.stringMatching(/^<a href="\/u\/ada"/)
		]);
	});
});
