// A reported message's text is what the reporter says the message held; the server cannot check
// it. "Plaintext not verified" stays beside the text whenever the server does not say it was
// verified, and the text is inert.
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { ReportedMessage } from '#lib/mod/api.ts';
import MessageText from './MessageText.svelte';

const message = (over: Partial<ReportedMessage> = {}): ReportedMessage => ({
	conversation_id: '9',
	seq: 4,
	sender_device_id: '12',
	plaintext: 'hello there',
	ciphertext_retained: true,
	plaintext_verified: false,
	...over
});
const html = (m: ReportedMessage): string =>
	render(MessageText, { props: { message: m } }).body.replace(/<!--.*?-->/g, '');

describe('a reported message', () => {
	it('carries the label "Plaintext not verified" when plaintext_verified is false', () => {
		const out = html(message());
		expect(out).toContain('Plaintext not verified');
		expect(out).toContain('hello there');
	});

	it('puts the label before the text, in the same figure', () => {
		const out = html(message());
		expect(out.indexOf('Plaintext not verified')).toBeLessThan(out.indexOf('hello there'));
		expect(out.startsWith('<figure')).toBe(true);
		expect(out.endsWith('</figure>')).toBe(true);
	});

	it('keeps the label for an empty text too', () => {
		expect(html(message({ plaintext: '' }))).toContain('Plaintext not verified');
	});

	it('keeps the label when the field is missing, which is not a claim of verification', () => {
		const m = message() as Partial<ReportedMessage>;
		delete m.plaintext_verified;
		expect(html(m as ReportedMessage)).toContain('Plaintext not verified');
	});

	it('drops the label only when the server says the text was verified', () => {
		const out = html(message({ plaintext_verified: true }));
		expect(out).not.toContain('Plaintext not verified');
		expect(out).toContain('Plaintext verified');
	});

	it('shows hostile text as text, with hidden characters marked and no live element', () => {
		const out = html(
			message({
				plaintext:
					'<script>alert(1)</script><img src=x onerror=alert(2)> [a](javascript:alert(3)) ‮evil‍'
			})
		);
		expect(out).toContain('&lt;script>alert(1)&lt;/script>');
		expect(out).toContain('&lt;img src=x onerror=alert(2)>');
		expect(out).not.toMatch(/<script|<img|<a\b/);
		expect(out).toContain('U+202E');
		expect(out).toContain('U+200D');
		expect(out).not.toContain('‮');
		expect(out).not.toContain('‍');
	});
});
