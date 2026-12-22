import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';
import LoginForm from './LoginForm.svelte';
import { logIn } from './login.ts';
import { me, setMe } from './session.svelte.ts';

const user: Me = {
	user: { id: '9', username: 'ada', display_name: '', avatar: null, is_private: false },
	role: 'user',
	is_minor: false,
	settings: {
		feed_mode_default: 'ranked',
		reels_mode_default: 'ranked',
		is_private: false,
		show_activity: true
	},
	bio: '',
	pending_deletion_at: null,
	has_password: true,
	security_events_since_last_seen: 0
};

afterEach(() => {
	vi.unstubAllGlobals();
	setMe(null);
});

function tagWithId(html: string, id: string): string {
	return new RegExp(`<[a-z]+\\b[^>]*\\sid="${id}"[^>]*>`).exec(html)?.[0] ?? '';
}

describe('login form', () => {
	const html = render(LoginForm, { props: {} }).body;

	it('has labelled username and password fields with the sign in autocomplete tokens', () => {
		const user = tagWithId(html, 'login-username');
		const password = tagWithId(html, 'login-password');
		expect(user).toContain('autocomplete="username"');
		expect(user).toContain('dir="auto"');
		expect(password).toContain('autocomplete="current-password"');
		expect(password).toContain('type="password"');
		expect(password).not.toMatch(/maxlength|minlength|pattern/);
		expect(html).toMatch(/<label[^>]*for="login-username"/);
		expect(html).toMatch(/<label[^>]*for="login-password"/);
		expect(html).toMatch(/<button[^>]*type="button"[^>]*aria-controls="login-password"/);
	});

	it('links sign up', () => {
		expect(html).toMatch(/href="\/signup"/);
	});
});

describe('logIn', () => {
	it('posts the username and password only, and signs the user in', async () => {
		const sent: { url: string; body: unknown }[] = [];
		vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
			sent.push({ url, body: JSON.parse(String(init.body)) });
			return new Response(JSON.stringify({ me: user }), {
				status: 200,
				headers: { 'Content-Type': 'application/json' }
			});
		});
		await expect(logIn('ada', 'correct horse battery')).resolves.toEqual(user);
		expect(sent).toEqual([
			{
				url: '/api/v1/auth/login/password',
				body: { username: 'ada', password: 'correct horse battery' }
			}
		]);
		expect(me.value).toEqual(user);
	});

	it('leaves the user signed out on a refusal', async () => {
		vi.stubGlobal(
			'fetch',
			async () =>
				new Response(
					JSON.stringify({
						error: { code: 'invalid_credentials', message: 'wrong username or password' }
					}),
					{ status: 401, headers: { 'Content-Type': 'application/json' } }
				)
		);
		await expect(logIn('ada', 'nope')).rejects.toMatchObject({ code: 'invalid_credentials' });
		expect(me.value).toBeNull();
	});
});

describe('login form, later cases', () => {
	it('gives the show control the constant name Show password', () => {
		const html = render(LoginForm, { props: {} }).body;
		expect(html).toMatch(
			/<button[^>]*aria-label="Show password"[^>]*aria-controls="login-password"|<button[^>]*aria-controls="login-password"[^>]*aria-label="Show password"/
		);
	});

	it('shows who is signed in, with a sign out control, instead of the form', () => {
		setMe(user);
		const html = render(LoginForm, { props: {} }).body;
		expect(html).not.toContain('id="login-password"');
		expect(html.replace(/<[^>]+>/g, '')).toContain('You are signed in as ada.');
		expect(html).toMatch(/<button[^>]*>\s*Sign out/);
	});

	it('marks the username as user text in the signed in line', () => {
		setMe({ ...user, user: { ...user.user, username: 'ada' } });
		const html = render(LoginForm, { props: {} }).body;
		expect(html).toMatch(/<bdi[^>]*>ada<\/bdi>|dir="auto"[^>]*>ada</);
	});
});
