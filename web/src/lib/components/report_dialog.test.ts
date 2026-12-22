import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { ApiFailure } from '#lib/api/client.ts';
import { CATEGORIES } from '#lib/safety/categories.ts';
import {
	ReportControl,
	messageTarget,
	reportBody,
	signInHref,
	type ReportTarget
} from '#lib/safety/report.ts';
import { REPORT_TEXT } from '#lib/safety/sentences.ts';
import { explanationProblem } from '#lib/safety/text.ts';
import ReportDialog from './ReportDialog.svelte';

const post: ReportTarget = { type: 'post', id: '77' };

// A control whose send is a spy the test answers by hand.
function control(target: ReportTarget = post, now = () => 0) {
	const sent: unknown[] = [];
	const answers: { resolve: () => void; reject: (e: unknown) => void }[] = [];
	const changes = vi.fn();
	const c = new ReportControl(
		target,
		(body) => {
			sent.push(body);
			return new Promise<void>((resolve, reject) => answers.push({ resolve, reject }));
		},
		changes,
		now
	);
	return { c, sent, answers, changes };
}

describe('the report body', () => {
	it('names a post, a comment and a user by their id', () => {
		for (const type of ['post', 'comment', 'user'] as const)
			expect(reportBody({ type, id: '5' }, 'terms_spam', 'x')).toEqual({
				target_type: type,
				target_id: '5',
				category: 'terms_spam',
				explanation: 'x'
			});
	});

	it('carries the conversation, the position and the plaintext of a message, and no target id', () => {
		const body = reportBody(
			{ type: 'message', conversationId: '9', seq: 4, plaintext: 'hello' },
			'terms_harassment',
			''
		);
		expect(body).toEqual({
			target_type: 'message',
			category: 'terms_harassment',
			explanation: '',
			conversation_id: '9',
			message_seq: 4,
			message_plaintext: 'hello'
		});
		expect(body).not.toHaveProperty('target_id');
	});
});

describe('the entry point for a message', () => {
	it('makes a target the server accepts, and none it would refuse', () => {
		expect(messageTarget('9', 0, 'hi')).toEqual({
			type: 'message',
			conversationId: '9',
			seq: 0,
			plaintext: 'hi'
		});
		expect(messageTarget('9', -1, 'hi')).toBeNull();
		expect(messageTarget('9', 1.5, 'hi')).toBeNull();
		expect(messageTarget('x', 1, 'hi')).toBeNull();
		expect(messageTarget('9', 1, '   ')).toBeNull();
		expect(messageTarget('9', 1, 'a'.repeat(20_001))).toBeNull();
		expect(messageTarget('9', 1, 'a'.repeat(20_000))).not.toBeNull();
	});
});

describe('the reasons', () => {
	it('are the 13 categories of the server, in its order', () => {
		expect(CATEGORIES.map((c) => c.value)).toEqual([
			'illegal_csam',
			'illegal_terrorism',
			'illegal_hate',
			'illegal_threat',
			'illegal_privacy',
			'illegal_ip',
			'illegal_other',
			'terms_nudity',
			'terms_harassment',
			'terms_spam',
			'terms_self_harm',
			'terms_impersonation',
			'terms_other'
		]);
		for (const c of CATEGORIES) expect(c.label).not.toMatch(/\s[-–—]\s/);
	});
});

describe('submitting a report', () => {
	it('asks for a reason first and sends nothing without one', async () => {
		const { c, sent } = control();
		await c.submit();
		expect(sent).toEqual([]);
		expect(c.errors.category).toBe(REPORT_TEXT.chooseReason);
		expect(c.phase).toBe('editing');
	});

	it('sends the reason alone: an explanation is optional', async () => {
		const { c, sent, answers } = control();
		c.category = 'terms_spam';
		const done = c.submit();
		expect(sent).toEqual([
			{ target_type: 'post', target_id: '77', category: 'terms_spam', explanation: '' }
		]);
		expect(c.phase).toBe('sending');
		answers[0].resolve();
		await done;
		expect(c.phase).toBe('sent');
		expect(c.error).toBe('');
	});

	it('counts the explanation in characters, as the server does', () => {
		const { c } = control();
		c.explanation = '\u{1F600}'.repeat(5000);
		expect(c.errors.explanation).toBeUndefined();
		expect(c.count).toBe('5,000 / 5,000');
		c.explanation += 'a';
		expect(c.count).toBe('5,001 / 5,000');
	});

	it('refuses an explanation over 5,000 characters, naming the count', async () => {
		const { c, sent } = control();
		c.category = 'terms_spam';
		c.explanation = 'a'.repeat(5001);
		await c.submit();
		expect(sent).toEqual([]);
		expect(c.errors.explanation).toBe('Use at most 5,000 characters; this has 5,001.');
	});

	it('refuses what the server refuses in an explanation, naming the place', async () => {
		const { c, sent } = control();
		c.category = 'terms_spam';
		for (const bad of ['ab\u0000c', 'ab‮c', 'ab\u0085c', 'ab؜c', 'ab\u007fc']) {
			c.explanation = bad;
			await c.submit();
			expect(c.errors.explanation, JSON.stringify(bad)).toBe(
				'Character 3 cannot be sent. Remove it.'
			);
		}
		expect(sent).toEqual([]);
		// Line breaks and tabs are the server's to accept.
		expect(explanationProblem('line one\n\tline two', false)).toBeNull();
	});

	it('sends one request however often it is tapped', async () => {
		const { c, sent, answers } = control();
		c.category = 'illegal_other';
		const first = c.submit();
		void c.submit();
		void c.submit();
		expect(sent).toHaveLength(1);
		answers[0].resolve();
		await first;
	});
});

describe('every refusal has a sentence, and the typed text stays', () => {
	async function refused(failure: ApiFailure, now = () => 0) {
		const { c, answers } = control(post, now);
		c.category = 'terms_harassment';
		c.explanation = 'what I wrote\nover two lines';
		const done = c.submit();
		answers[0].reject(failure);
		await done;
		return c;
	}

	it('404: the target is gone or hidden', async () => {
		const c = await refused(new ApiFailure('not_found', 404, 'x'));
		expect(c.error).toBe(REPORT_TEXT.gone);
		expect(c.error).toBe('This is not here any more, or you cannot see it. Nothing was sent.');
		expect(c.phase).toBe('editing');
	});

	it('422: the server did not accept it', async () => {
		const c = await refused(new ApiFailure('validation_failed', 422, 'x'));
		expect(c.error).toBe('Some details were not accepted. Check them and try again.');
	});

	it('401: says the reporter is signed out and offers Sign in, which returns to the same place', async () => {
		const c = await refused(new ApiFailure('unauthenticated', 401, 'x'));
		expect(c.error).toBe('You are signed out. Sign in again.');
		expect(c.signedOut).toBe(true);
		expect(c.phase).toBe('editing');
		expect(c.explanation).toBe('what I wrote\nover two lines');
		expect(signInHref('/u/ada', '?tab=1')).toBe('/login?next=%2Fu%2Fada%3Ftab%3D1');
		expect(signInHref('/u/ada', '')).toBe('/login?next=%2Fu%2Fada');
	});

	it('another refusal does not offer Sign in', async () => {
		expect((await refused(new ApiFailure('not_found', 404, 'x'))).signedOut).toBe(false);
	});

	it('shows the Sign in link in the dialog only after a 401', () => {
		const source = readFileSync(new URL('./ReportDialog.svelte', import.meta.url), 'utf8');
		expect(source).toMatch(/\{#if signedOut\}/);
		expect(source).toContain('signInHref(');
		expect(
			render(ReportDialog, { props: { target: post, noun: 'post', onclose: () => {} } }).body
		).not.toContain('/login?next');
	});

	it('429: says the wait, keeps the text and the reason, and holds the button for the wait', async () => {
		let now = 1000;
		const c = await refused(new ApiFailure('rate_limited', 429, 'x', 45), () => now);
		expect(c.error).toBe('Too many attempts. Try again in 45 seconds.');
		expect(c.category).toBe('terms_harassment');
		expect(c.explanation).toBe('what I wrote\nover two lines');
		expect(c.phase).toBe('editing');
		expect(c.waiting()).toBe(true);
		now = 1000 + 44_999;
		expect(c.waiting()).toBe(true);
		now = 1000 + 45_000;
		expect(c.waiting()).toBe(false);
	});

	it('429 without a wait holds 10 seconds and promises no time', async () => {
		const c = await refused(new ApiFailure('rate_limited', 429, 'x'));
		expect(c.error).toBe('Too many attempts. Try again later.');
	});

	it('does not send during a wait, and sends the same text after it', async () => {
		let now = 0;
		const { c, sent, answers } = control(post, () => now);
		c.category = 'terms_spam';
		c.explanation = 'again';
		const first = c.submit();
		answers[0].reject(new ApiFailure('rate_limited', 429, 'x', 30));
		await first;
		now = 10_000;
		await c.submit();
		expect(sent).toHaveLength(1);
		now = 30_000;
		const second = c.submit();
		expect(sent).toHaveLength(2);
		expect(sent[1]).toEqual(sent[0]);
		answers[1].resolve();
		await second;
		expect(c.phase).toBe('sent');
	});

	it('an outage and a server failure say so and keep the text', async () => {
		const down = await refused(new ApiFailure('unavailable', 0, 'x'));
		expect(down.error).toBe(
			'The server could not be reached. Check your connection and try again.'
		);
		expect(down.explanation).toBe('what I wrote\nover two lines');
		const broken = await refused(new ApiFailure('internal', 500, 'x'));
		expect(broken.error).toBe('Something went wrong. Try again in a moment.');
		const out = await refused(new ApiFailure('unauthenticated', 401, 'x'));
		expect(out.error).toBe('You are signed out. Sign in again.');
	});

	it('clears the sentence when the reporter edits', async () => {
		const c = await refused(new ApiFailure('not_found', 404, 'x'));
		c.explanation += '!';
		c.clearError();
		expect(c.error).toBe('');
	});
});

describe('the dialog', () => {
	const html = () =>
		render(ReportDialog, { props: { target: post, noun: 'post', onclose: () => {} } }).body;

	it('is a modal dialog named by its heading, with a live region for errors', () => {
		const body = html();
		expect(body).toMatch(/<dialog[^>]*aria-labelledby="([^"]+)"/);
		expect(body).toMatch(/<h2[^>]*>Report this post<\/h2>/);
		expect(body).toMatch(/role="alert"/);
	});

	it('tells the reporter plainly that the reported person is not told who reported', () => {
		expect(html()).toContain(
			'The person you report is not told that you reported them, or who you are.'
		);
		expect(REPORT_TEXT.anonymous).toBe(
			'The person you report is not told that you reported them, or who you are.'
		);
	});

	it('offers the 13 reasons in a labelled select and a labelled explanation with its counter', () => {
		const body = html();
		expect(body.match(/<option/g)?.length).toBe(14);
		expect(body).toMatch(/<label[^>]*for="([^"]+)"[^>]*>Reason<\/label>/);
		expect(body).toMatch(/<label[^>]*>Tell us more \(optional\)<\/label>/);
		expect(body).toContain('0 / 5,000');
		expect(body).toMatch(/<button[^>]*type="submit"[^>]*>Send report<\/button>/);
	});

	it('names a comment, a profile and a message in its heading', () => {
		const heading = (noun: 'comment' | 'profile' | 'message') =>
			render(ReportDialog, { props: { target: post, noun, onclose: () => {} } }).body;
		expect(heading('comment')).toContain('Report this comment');
		expect(heading('profile')).toContain('Report this profile');
		expect(heading('message')).toContain('Report this message');
	});

	it('shows no inner HTML from a text: no raw html tag in the component', async () => {
		const { readFileSync } = await import('node:fs');
		const source = readFileSync(new URL('./ReportDialog.svelte', import.meta.url), 'utf8');
		expect(source).not.toContain('{@html');
	});
});
