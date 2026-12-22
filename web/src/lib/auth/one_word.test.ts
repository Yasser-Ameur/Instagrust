import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Meta } from '#lib/api/types.ts';
import { nav } from '#lib/nav.ts';
import LoginForm from './LoginForm.svelte';
import SignupForm from './SignupForm.svelte';

// A link's visible label, its accessible name and the heading of the page it opens are one word
// (WCAG 2.5.3). The product's word for creating an account is "Sign up" (PRD R1 to R9), the
// header's link and the page title already say it, so the heading and the link of sign in do too.

const meta: Meta = {
	product_name: 'Example',
	source_url: 'https://code.example.org/snd',
	licence: 'AGPL-3.0',
	terms_version: 1,
	min_age: 16,
	signup_mode: 'open',
	chat_enabled: true,
	video_enabled: true,
	ranked_enabled: true,
	instants_archive_days: 365,
	public_media_prefix: '/m/'
};

const WORD = 'Sign up';

describe('one word for sign up', () => {
	it('is the label of the header link', () => {
		expect(nav.find((e) => e.href === '/signup')?.label).toBe(WORD);
	});

	it('heads the sign up page', () => {
		const html = render(SignupForm, { props: { meta, wasm: true } }).body;
		expect(/<h1 id="signup-title">([^<]*)<\/h1>/.exec(html)?.[1]).toBe(WORD);
	});

	it('names the link from sign in', () => {
		const html = render(LoginForm, { props: {} }).body;
		expect(/<a href="[^"]*\/signup">([^<]*)<\/a>/.exec(html)?.[1]).toBe(WORD);
	});
});
