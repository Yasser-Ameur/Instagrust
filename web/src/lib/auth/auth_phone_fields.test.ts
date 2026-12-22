import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import type { Meta } from '#lib/api/types.ts';
import RecoveryKit from '#lib/components/RecoveryKit.svelte';
import LoginForm from './LoginForm.svelte';
import SignupForm from './SignupForm.svelte';

// Every field of the sign in, sign up and recovery kit screens tells a phone which keyboard to
// open, what to fill in, whether to capitalise, and what its enter key does. Text fields are
// 16 px, so iOS does not zoom the page when one takes focus.

const meta: Meta = {
	product_name: 'Example',
	source_url: 'https://code.example.org/snd',
	licence: 'AGPL-3.0',
	terms_version: 1,
	min_age: 16,
	signup_mode: 'invite',
	chat_enabled: true,
	video_enabled: true,
	ranked_enabled: true,
	instants_archive_days: 365,
	public_media_prefix: '/m/'
};

const tagWithId = (html: string, id: string) =>
	new RegExp(`<input\\b[^>]*\\sid="${id}"[^>]*>`).exec(html)?.[0] ?? '';

const login = render(LoginForm, { props: {} }).body;
const signup = render(SignupForm, { props: { meta, wasm: true } }).body;
const kit = render(RecoveryKit, {
	props: {
		username: 'ada',
		recoveryCodes: Array.from({ length: 10 }, (_, i) => `AB${i}D-EFGH-JKMN`),
		recoveryKey: '1' + 'ABCDEFGHJKMNPQRSTVWXYZ0123456789'.repeat(2).slice(0, 51),
		onconfirmed: () => {}
	}
}).body;

const USERNAME = {
	type: 'text',
	inputmode: 'text',
	autocomplete: 'username',
	autocapitalize: 'none',
	autocorrect: 'off',
	spellcheck: 'false'
};
const PASSWORD = {
	type: 'password',
	autocapitalize: 'none',
	autocorrect: 'off',
	spellcheck: 'false'
};

const FIELDS: [string, string, Record<string, string>][] = [
	['sign in', 'login-username', { ...USERNAME, enterkeyhint: 'next' }],
	[
		'sign in',
		'login-password',
		{ ...PASSWORD, autocomplete: 'current-password', enterkeyhint: 'go' }
	],
	['sign up', 'signup-username', { ...USERNAME, enterkeyhint: 'next' }],
	[
		'sign up',
		'signup-password',
		{ ...PASSWORD, autocomplete: 'new-password', enterkeyhint: 'next' }
	],
	[
		'sign up',
		'signup-year',
		{
			type: 'text',
			inputmode: 'numeric',
			autocomplete: 'bday-year',
			maxlength: '4',
			enterkeyhint: 'next'
		}
	],
	[
		'sign up',
		'signup-invite',
		{
			type: 'text',
			inputmode: 'text',
			autocomplete: 'off',
			autocapitalize: 'characters',
			autocorrect: 'off',
			spellcheck: 'false',
			enterkeyhint: 'next'
		}
	],
	...[0, 1, 2].map((i): [string, string, Record<string, string>] => [
		'recovery kit',
		`kit-check-${i}`,
		{
			type: 'text',
			inputmode: 'text',
			autocomplete: 'off',
			autocapitalize: 'characters',
			autocorrect: 'off',
			spellcheck: 'false',
			maxlength: '1',
			enterkeyhint: 'next'
		}
	]),
	[
		'recovery kit',
		'kit-check-3',
		{
			type: 'text',
			inputmode: 'text',
			autocomplete: 'off',
			autocapitalize: 'characters',
			autocorrect: 'off',
			spellcheck: 'false',
			maxlength: '1',
			enterkeyhint: 'go'
		}
	]
];

const SCREENS: Record<string, string> = {
	'sign in': login,
	'sign up': signup,
	'recovery kit': kit
};

describe('phone keyboards on the account screens', () => {
	it.each(FIELDS)('%s: %s', (screen, id, want) => {
		const tag = tagWithId(SCREENS[screen], id);
		expect(tag, id).not.toBe('');
		for (const [name, value] of Object.entries(want)) {
			expect(new RegExp(`\\s${name}="([^"]*)"`).exec(tag)?.[1], `${id} ${name}`).toBe(value);
		}
	});

	it('gives the terms checkbox the 16 px text of the page', () => {
		const css = readFileSync(new URL('./forms.css', import.meta.url), 'utf8');
		const rule = /\.auth-check input \{([^}]*)\}/.exec(css)?.[1] ?? '';
		expect(rule).toMatch(/font:\s*inherit/);
	});

	it('keeps 8 px between the terms checkbox and the link below it', () => {
		const css = readFileSync(new URL('./forms.css', import.meta.url), 'utf8');
		expect(css).toMatch(
			/\.auth-check \+ \.auth-hint \{[^}]*margin-block-start:\s*var\(--space-2\)/
		);
	});
});
