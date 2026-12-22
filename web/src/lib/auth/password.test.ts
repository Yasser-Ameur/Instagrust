import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { PASSWORD_HINT, passwordProblem } from './password.ts';
import { validateSignup } from './signup.ts';
import { validateRecover } from '../../routes/(auth)/recover/recover.ts';

// The server counts a password in bytes, 12 to 128 (crates/sn-accounts/src/routes.rs). The client
// counts the same way and says so in words a person can follow: 12 to 128 characters, where an
// accented letter or an emoji counts as more than one.

const bytes = (s: string) => new TextEncoder().encode(s).length;
const EMOJI = '\u{1F600}';

describe('the password rule, counted in bytes like the server', () => {
	it('refuses 11 bytes and accepts 12 and 128', () => {
		expect(passwordProblem('a'.repeat(11))).toMatch(/^Too short/);
		expect(passwordProblem('a'.repeat(12))).toBe('');
		expect(passwordProblem('a'.repeat(128))).toBe('');
		expect(passwordProblem('a'.repeat(129))).toMatch(/^Too long/);
	});

	it('accepts 11 emoji, which are 44 bytes, and refuses 33, which are 132', () => {
		expect(bytes(EMOJI.repeat(11))).toBe(44);
		expect(passwordProblem(EMOJI.repeat(11))).toBe('');
		expect(passwordProblem(EMOJI.repeat(32))).toBe('');
		expect(passwordProblem(EMOJI.repeat(33))).toMatch(/^Too long/);
		expect(passwordProblem(EMOJI.repeat(2))).toMatch(/^Too short/);
		expect(passwordProblem(EMOJI.repeat(3))).toBe('');
	});

	it('counts an accented letter as two bytes at both edges', () => {
		expect(passwordProblem('é'.repeat(5))).toMatch(/^Too short/);
		expect(passwordProblem('é'.repeat(6))).toBe('');
		expect(passwordProblem('é'.repeat(64))).toBe('');
		expect(passwordProblem('é'.repeat(65))).toMatch(/^Too long/);
	});

	it('asks for a password when there is none', () => {
		expect(passwordProblem('')).toBe('');
		expect(passwordProblem('', 'Enter a new password.')).toBe('Enter a new password.');
	});

	it('says in words that characters beyond the first byte count as more than one', () => {
		for (const text of [PASSWORD_HINT, passwordProblem('a'), passwordProblem('a'.repeat(200))]) {
			expect(text).toContain('12 to 128 characters');
			expect(text).toContain(
				'Letters outside the basic Latin alphabet and emoji count as more than one'
			);
			expect(text).not.toMatch(/[–—]| - /);
		}
	});
});

describe('every form that takes a new password uses it', () => {
	const form = (over: Partial<Parameters<typeof validateSignup>[0]> = {}) =>
		validateSignup(
			{
				username: 'ada',
				password: 'x',
				birthYear: '1990',
				birthMonth: '01',
				terms: true,
				inviteCode: '',
				...over
			} as Parameters<typeof validateSignup>[0],
			'open'
		);

	it('sign up', () => {
		expect(form({ password: EMOJI.repeat(11) }).password).toBeUndefined();
		expect(form({ password: 'a'.repeat(129) }).password).toMatch(/^Too long/);
		expect(form({ password: 'a'.repeat(11) }).password).toMatch(/^Too short/);
	});

	it('recovery', () => {
		const at = (password: string) =>
			validateRecover({ username: 'ada', code: 'abcdefghjkmn', password }).password;
		expect(at(EMOJI.repeat(11))).toBeUndefined();
		expect(at('a'.repeat(129))).toMatch(/^Too long/);
		expect(at('')).toBe('Enter a new password.');
	});

	it('password change and the three pages show the hint', () => {
		for (const file of [
			'../../lib/auth/SignupForm.svelte',
			'../../routes/(app)/settings/security/+page.svelte',
			'../../routes/(auth)/recover/+page.svelte'
		]) {
			const source = readFileSync(new URL(file, import.meta.url), 'utf8');
			expect(source, file).toContain('PASSWORD_HINT');
			expect(source, file).not.toMatch(/At least 12 characters/);
		}
		const security = readFileSync(
			new URL('../../routes/(app)/settings/security/+page.svelte', import.meta.url),
			'utf8'
		);
		expect(security).toContain('passwordProblem(');
		expect(security).not.toContain('new TextEncoder()');
	});
});
