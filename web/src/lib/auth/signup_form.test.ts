import { afterEach, describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Me, Meta } from '#lib/api/types.ts';
import { setMe } from './session.svelte.ts';
import SignupForm from './SignupForm.svelte';
import { validateSignup, type SignupFields } from './signup.ts';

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

function form(props: { meta?: Meta | null; wasm?: boolean }): string {
	return render(SignupForm, {
		props: { meta: props.meta === undefined ? meta : props.meta, wasm: props.wasm ?? true }
	}).body;
}

// The opening tag of the element with this id.
function tagWithId(html: string, id: string): string {
	return new RegExp(`<[a-z]+\\b[^>]*\\sid="${id}"[^>]*>`).exec(html)?.[0] ?? '';
}

function attr(tag: string, name: string): string | null {
	return new RegExp(`\\s${name}="([^"]*)"`).exec(tag)?.[1] ?? null;
}

const valid: SignupFields = {
	username: 'ada.l_1',
	password: 'twelve bytes',
	birthYear: '1990',
	birthMonth: '04',
	terms: true,
	inviteCode: ''
};

const now = new Date(Date.UTC(2026, 11, 6));

const signedIn: Me = {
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

describe('sign up form', () => {
	const html = form({});

	it('has a labelled username, password, birth month and terms control', () => {
		for (const id of [
			'signup-username',
			'signup-password',
			'signup-month',
			'signup-year',
			'signup-terms'
		]) {
			expect(tagWithId(html, id), id).not.toBe('');
			expect(html, id).toMatch(new RegExp(`<label[^>]*for="${id}"`));
		}
		expect(html).toMatch(/<form[^>]*novalidate/);
	});

	it('uses the autocomplete tokens and input types that fit', () => {
		const user = tagWithId(html, 'signup-username');
		expect(attr(user, 'autocomplete')).toBe('username');
		expect(attr(user, 'autocapitalize')).toBe('none');
		expect(attr(user, 'spellcheck')).toBe('false');
		expect(attr(user, 'dir')).toBe('auto');
		const password = tagWithId(html, 'signup-password');
		expect(attr(password, 'type')).toBe('password');
		expect(attr(password, 'autocomplete')).toBe('new-password');
		const year = tagWithId(html, 'signup-year');
		expect(attr(year, 'inputmode')).toBe('numeric');
		expect(attr(year, 'autocomplete')).toBe('bday-year');
		expect(attr(tagWithId(html, 'signup-month'), 'autocomplete')).toBe('bday-month');
		expect(attr(tagWithId(html, 'signup-terms'), 'type')).toBe('checkbox');
	});

	it('sets no maximum length and no pattern on the password, and blocks no paste', () => {
		const password = tagWithId(html, 'signup-password');
		expect(password).not.toMatch(/maxlength|minlength|pattern/);
		expect(html).not.toMatch(/onpaste|paste/i);
	});

	it('has a show control for the password', () => {
		expect(html).toMatch(/<button[^>]*type="button"[^>]*aria-controls="signup-password"[^>]*>/);
		expect(html).toMatch(/aria-pressed="false"/);
	});

	it('asks the birth month as a month and a year only, never a day', () => {
		expect(html).not.toMatch(/bday-day|bday"|type="date"|\bDay\b/);
		expect(html).toContain('<legend');
		const months = [...html.matchAll(/<option value="(\d\d)"/g)].map((m) => m[1]);
		expect(months).toEqual([
			'01',
			'02',
			'03',
			'04',
			'05',
			'06',
			'07',
			'08',
			'09',
			'10',
			'11',
			'12'
		]);
	});

	it('states the age rule from /meta', () => {
		expect(html).toContain('at least 16');
		expect(form({ meta: { ...meta, min_age: 18 } })).toContain('at least 18');
	});

	it('ties each hint to its control with aria-describedby', () => {
		const user = tagWithId(html, 'signup-username');
		const describedBy = attr(user, 'aria-describedby') ?? '';
		expect(describedBy).not.toBe('');
		for (const id of describedBy.split(' ')) expect(html).toContain(`id="${id}"`);
	});

	it('shows no invite field in open mode', () => {
		expect(tagWithId(html, 'signup-invite')).toBe('');
	});

	it('shows the invite field in invite mode', () => {
		const invite = form({ meta: { ...meta, signup_mode: 'invite' } });
		const tag = tagWithId(invite, 'signup-invite');
		expect(tag).not.toBe('');
		expect(invite).toMatch(/<label[^>]*for="signup-invite"/);
		expect(attr(tag, 'autocomplete')).toBe('off');
	});

	it('says sign up is closed and shows no form in closed mode', () => {
		const closed = form({ meta: { ...meta, signup_mode: 'closed' } });
		expect(closed).not.toContain('<form');
		expect(closed).toContain('Sign up is closed');
	});

	it('says the server could not be reached when /meta did not answer', () => {
		const down = form({ meta: null });
		expect(down).not.toContain('<form');
		expect(down).toContain('could not be reached');
	});
});

describe('sign up validation', () => {
	it('accepts a valid form', () => {
		expect(validateSignup(valid, 'open', now)).toEqual({});
	});

	it('applies the username rule of the server: 3 to 30 of letters, digits, _ and .', () => {
		expect(validateSignup({ ...valid, username: 'ab' }, 'open', now).username).toBeDefined();
		expect(
			validateSignup({ ...valid, username: 'a'.repeat(31) }, 'open', now).username
		).toBeDefined();
		expect(validateSignup({ ...valid, username: 'ad a' }, 'open', now).username).toBeDefined();
		expect(
			validateSignup({ ...valid, username: 'a'.repeat(30) }, 'open', now).username
		).toBeUndefined();
	});

	it('counts the password in bytes, 12 to 128, as the server does', () => {
		expect(
			validateSignup({ ...valid, password: 'x'.repeat(11) }, 'open', now).password
		).toBeDefined();
		// Four characters of three bytes each are 12 bytes.
		expect(
			validateSignup({ ...valid, password: '日本語字' }, 'open', now).password
		).toBeUndefined();
		expect(
			validateSignup({ ...valid, password: 'x'.repeat(128) }, 'open', now).password
		).toBeUndefined();
		expect(
			validateSignup({ ...valid, password: 'x'.repeat(129) }, 'open', now).password
		).toBeDefined();
	});

	it('accepts birth months from 1900-01 to the current month only', () => {
		const at = (birthYear: string, birthMonth: string) =>
			validateSignup({ ...valid, birthYear, birthMonth }, 'open', now).birth;
		expect(at('1900', '01')).toBeUndefined();
		expect(at('1899', '12')).toBeDefined();
		expect(at('2026', '12')).toBeUndefined();
		expect(at('2027', '01')).toBeDefined();
		expect(at('', '04')).toBeDefined();
		expect(at('1990', '')).toBeDefined();
		expect(at('19x0', '04')).toBeDefined();
	});

	it('needs the terms accepted', () => {
		expect(validateSignup({ ...valid, terms: false }, 'open', now).terms).toBeDefined();
	});

	it('needs an invite code only in invite mode', () => {
		expect(validateSignup(valid, 'invite', now).invite).toBeDefined();
		expect(validateSignup({ ...valid, inviteCode: 'ABCD' }, 'invite', now).invite).toBeUndefined();
		expect(validateSignup(valid, 'open', now).invite).toBeUndefined();
	});
});

describe('sign up form, later cases', () => {
	const html = form({});

	afterEach(() => {
		setMe(null);
	});

	it('gives the show control the constant name Show password, with aria-pressed', () => {
		const button = /<button[^>]*aria-controls="signup-password"[^>]*>/.exec(html)?.[0] ?? '';
		expect(attr(button, 'aria-label')).toBe('Show password');
		expect(attr(button, 'aria-pressed')).toBe('false');
	});

	it('references the birth month hint from one control only', () => {
		const refs = [...html.matchAll(/aria-describedby="([^"]*)"/g)].filter((m) =>
			m[1].split(' ').includes('signup-birth-hint')
		);
		expect(refs).toHaveLength(1);
	});

	it('wraps the terms checkbox in its label, so the label is the hit area', () => {
		expect(html).toMatch(/<label[^>]*class="auth-check"[^>]*>\s*<input[^>]*id="signup-terms"/);
	});

	it('words the password hint in characters', () => {
		expect(html).toContain(
			'12 to 128 characters. Letters outside the basic Latin alphabet and emoji count as more than one. A long phrase is easy to remember.'
		);
		expect(html).not.toContain('128 bytes');
	});

	it('shows who is signed in, with a sign out control, instead of the form', () => {
		setMe(signedIn);
		const page = form({});
		expect(page).not.toContain('<form novalidate');
		expect(page.replace(/<[^>]+>/g, '')).toContain('You are signed in as ada.');
		expect(page).toMatch(/<button[^>]*>\s*Sign out/);
	});
});

describe('sign up validation, later cases', () => {
	it('says too short and too long by the same words as the hint', () => {
		expect(validateSignup({ ...valid, password: 'x'.repeat(11) }, 'open', now).password).toBe(
			'Too short. Use 12 to 128 characters. Letters outside the basic Latin alphabet and emoji count as more than one.'
		);
		expect(validateSignup({ ...valid, password: 'x'.repeat(129) }, 'open', now).password).toBe(
			'Too long. Use 12 to 128 characters. Letters outside the basic Latin alphabet and emoji count as more than one.'
		);
	});
});

describe('the privacy notice at sign up', () => {
	it('is linked beside the terms, before the person accepts anything', () => {
		const html = form({});
		expect(html).toMatch(/<a[^>]*href="\/legal\/privacy"[^>]*>[\s\S]*?privacy notice/i);
	});
});
