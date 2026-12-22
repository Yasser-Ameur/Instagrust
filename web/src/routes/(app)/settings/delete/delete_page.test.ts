import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me } from '#lib/api/types.ts';

vi.mock('$app/state', () => ({ page: { params: {}, url: new URL('http://localhost/') } }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { user } = await import('#lib/feed/test-support.ts');
const { default: Page } = await import('./+page.svelte');

const account = (): Me =>
	({
		user: user('1', 'ada'),
		role: 'user',
		is_minor: false,
		settings: {
			feed_mode_default: 'chronological',
			reels_mode_default: 'popular',
			is_private: false,
			show_activity: true
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: 0
	}) as Me;

const html = () => {
	setMe(account());
	return render(Page, { props: {} }).body.replace(/<!--.*?-->/g, '');
};

describe('the delete account screen', () => {
	it('spells out the 30 days, what others see, what is kept, the chats and the recovery key', () => {
		const body = html();
		expect(body).toMatch(/<h1[^>]*>\s*Delete your account\s*<\/h1>/);
		expect(body).toContain('hidden');
		expect(body).toContain('the privacy notice');
		expect(body).toContain('records of decisions');
		expect(body).toContain('cannot be deleted');
		expect(body).toContain('recovery key');
	});

	it('asks for the username first, with a label, and has one destructive path only', () => {
		const body = html();
		expect(body).toMatch(/<label[^>]*for="delete-username"[^>]*>[\s\S]*Type your username/);
		expect(body).toMatch(/<input[^>]*id="delete-username"[^>]*autocomplete="off"/);
		expect(body.match(/<button/g)).toHaveLength(1);
		expect(body).toMatch(
			/<button[^>]*type="submit"[^>]*>\s*Continue to delete my account\s*<\/button>/
		);
		expect(body).not.toContain('current-password');
	});

	it('offers the export and the privacy notice before the person goes on', () => {
		const body = html();
		expect(body).toMatch(/<a[^>]*href="\/settings\/export"/);
		expect(body).toMatch(/<a[^>]*href="\/legal\/privacy"/);
	});

	it('keeps an alert region for a refusal', () => {
		expect(html()).toMatch(/role="alert"/);
	});
});

// The tests run without a browser, so, like the other layout tests of this app, the order of the
// two confirmations is read from the page's source: no mismatched username may reach the
// password step, and nothing but the step up sends DELETE /me.
describe('the order of the two confirmations on the delete screen', () => {
	const source = readFileSync(new URL('./+page.svelte', import.meta.url), 'utf8').replace(
		/\s+/g,
		' '
	);

	it('stops a username that does not match before the password step', () => {
		const guard = 'if (!usernameMatches(typed, username)) { mismatch = true;';
		const guardAt = source.indexOf(guard);
		const returnAt = source.indexOf('return; }', guardAt);
		const stepAt = source.indexOf("step = 'confirm';");
		expect(guardAt).toBeGreaterThan(-1);
		expect(returnAt).toBeGreaterThan(guardAt);
		expect(stepAt).toBeGreaterThan(returnAt);
		expect(source.match(/step = 'confirm'/g)).toHaveLength(1);
	});

	it('sends DELETE /me from the step up only, and shows the step up only at the second step', () => {
		expect(source.match(/requestDeletion\(/g)).toHaveLength(1);
		const confirmAt = source.indexOf('async function confirm(');
		expect(source.indexOf('requestDeletion(')).toBeGreaterThan(confirmAt);
		expect(source).toContain('onconfirm={confirm}');
		const form = source.indexOf("{#if step === 'form'}");
		const second = source.indexOf('{:else}', form);
		expect(source.indexOf('<StepUp')).toBeGreaterThan(second);
		expect(source.match(/<StepUp/g)).toHaveLength(1);
		expect(source.indexOf('<form')).toBeLessThan(second);
	});
});

// The date comes from GET /meta, which the server renders no copy of, so the page is read as source.
describe('the erase date on the delete screen', () => {
	const source = readFileSync(new URL('./+page.svelte', import.meta.url), 'utf8').replace(
		/\s+/g,
		' '
	);

	it('asks /meta for the wait and shows the sentence before the confirmation', () => {
		expect(source).toContain('refreshMeta()');
		expect(source).toContain('deletion_grace_days');
		expect(source).toContain('erasureLine(');
		expect(source.indexOf('erasureLine(')).toBeGreaterThan(-1);
		expect(source.indexOf('{#if erasureSentence}')).toBeLessThan(source.indexOf('confirm.title'));
	});

	it('shows the old wording and no date until the server has answered', () => {
		const body = html();
		expect(body).toContain('erases it after a wait.');
		expect(body).not.toContain('will be erased on');
	});
});
