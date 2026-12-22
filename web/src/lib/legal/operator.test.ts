import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Meta, OperatorMeta } from '#lib/api/types.ts';
import { contactHref, operatorRows, webHref } from './operator.ts';
import OperatorDetails from './OperatorDetails.svelte';

const operator = (over: Partial<OperatorMeta> = {}): OperatorMeta => ({
	published: true,
	name: 'Example Association',
	postal_address: '1 Example Street\n1000 Example City',
	privacy_contact: 'privacy@example.org',
	supervisory_authority_name: 'Example Data Protection Authority',
	supervisory_authority_url: 'https://dpa.example.org/complaints',
	country: 'Examplia',
	eu_representative: null,
	dpo_contact: 'https://example.org/dpo',
	transfers: 'none',
	contact_languages: 'English, French',
	processors: null,
	...over
});

const meta = (op: OperatorMeta | undefined): Meta => ({
	product_name: 'Example',
	source_url: 'https://code.example.org/',
	licence: 'AGPL-3.0',
	terms_version: 1,
	min_age: 16,
	signup_mode: 'open',
	chat_enabled: true,
	video_enabled: true,
	ranked_enabled: true,
	instants_archive_days: 30,
	public_media_prefix: '/m/',
	operator: op
});

const html = (m: Meta | null, props: Record<string, unknown> = {}) =>
	render(OperatorDetails, { props: { meta: m, ...props } }).body.replace(/<!--.*?-->/g, '');

describe('the links the operator details may carry', () => {
	it('turns an email address into a mailto link and keeps https and mailto', () => {
		expect(contactHref('privacy@example.org')).toBe('mailto:privacy@example.org');
		expect(contactHref('mailto:privacy@example.org')).toBe('mailto:privacy@example.org');
		expect(contactHref('https://example.org/privacy')).toBe('https://example.org/privacy');
	});

	it('refuses every other scheme and anything that is not a single address', () => {
		for (const bad of [
			'javascript:alert(1)',
			'data:text/html,x',
			'http://example.org',
			'//example.org',
			'https://',
			'https://user:pw@evil.example.org/',
			'https://user@evil.example.org/',
			'https://@evil.example.org/',
			'a b@example.org',
			'x@y@z',
			'',
			'  '
		]) {
			expect(contactHref(bad), bad).toBeNull();
		}
		expect(webHref('https://dpa.example.org/')).toBe('https://dpa.example.org/');
		// An at sign after the host belongs to the path and is fine.
		expect(webHref('https://dpa.example.org/@team')).toBe('https://dpa.example.org/@team');
		expect(webHref('https://user:pw@evil.example.org/')).toBeNull();
		for (const bad of [
			'http://dpa.example.org',
			'mailto:a@b.org',
			'javascript:1',
			'dpa.example.org'
		]) {
			expect(webHref(bad), bad).toBeNull();
		}
	});
});

describe('the operator details block', () => {
	it('lists every detail the operator gave, with the contact as a link', () => {
		const body = html(meta(operator()));
		for (const text of [
			'Example Association',
			'1 Example Street',
			'1000 Example City',
			'Examplia',
			'Example Data Protection Authority'
		]) {
			expect(body, text).toContain(text);
		}
		expect(body).toMatch(/<a[^>]*href="mailto:privacy@example\.org"/);
		expect(body).toMatch(/<a[^>]*href="https:\/\/dpa\.example\.org\/complaints"/);
		expect(body).toMatch(/<a[^>]*href="https:\/\/example\.org\/dpo"/);
		expect(body).not.toContain('has not published');
	});

	it('counts a value of invisible characters as not given, as the server does', () => {
		const rows = operatorRows(
			operator({ name: '\uFEFF', country: '\u200B', contact_languages: ' ', processors: '---' })
		);
		const labels = rows.map((r) => r.label);
		expect(labels).not.toContain('Operator');
		expect(labels).not.toContain('Country');
		expect(labels).not.toContain('Languages');
		expect(labels).not.toContain('Providers that handle data for the operator');
		// A name in another script is a name.
		expect(
			operatorRows(operator({ name: '\u0645\u0624\u0633\u0633\u0629' })).map((r) => r.label)
		).toContain('Operator');
	});

	it('lists the transfers, the languages and the processors', () => {
		const rows = operatorRows(operator({ processors: 'Example Hosting Ltd' }));
		const text = (label: string) => rows.find((r) => r.label === label)?.text;
		expect(text('Transfers outside the European Economic Area')).toBe(
			'The operator states that your data is not sent outside the European Economic Area.'
		);
		expect(text('Languages')).toBe('English, French');
		expect(text('Providers that handle data for the operator')).toBe('Example Hosting Ltd');
		const other = operatorRows(operator({ transfers: 'Backups go to Examplia.' }));
		expect(other.find((r) => r.label.startsWith('Transfers'))?.text).toBe(
			'Backups go to Examplia.'
		);
		// The word none in any case, with spaces around it, still means none.
		const loud = operatorRows(operator({ transfers: ' None ' }));
		expect(loud.find((r) => r.label.startsWith('Transfers'))?.text).toContain('not sent outside');
	});

	it('leaves out a detail that was not given instead of printing a blank', () => {
		const rows = operatorRows(operator({ postal_address: null, dpo_contact: null }));
		const labels = rows.map((r) => r.label);
		expect(labels).toContain('Operator');
		expect(labels).not.toContain('Postal address');
		expect(labels).not.toContain('Data protection officer');
		expect(labels).not.toContain('Representative in the European Union');
	});

	it('shows the banner when the instance has not published its details', () => {
		for (const m of [meta(operator({ published: false, name: null })), meta(undefined)]) {
			const body = html(m);
			expect(body).toContain('This instance has not published its operator details');
			expect(body).toMatch(/role="note"/);
		}
	});

	it('says the details are loading until /meta answers, and could not be loaded if it fails', () => {
		const loading = html(undefined as unknown as null);
		expect(loading).toContain('Loading the operator');
		expect(loading).not.toContain('This instance has not published');
		const failed = html(null);
		expect(failed).toContain('could not be loaded');
		expect(failed).not.toContain('This instance has not published');
	});

	it('renders operator text as text, never as markup', () => {
		const hostile = '<script>alert(1)</script><img src=x onerror=alert(1)>';
		const body = html(
			meta(
				operator({
					name: hostile,
					postal_address: hostile,
					country: hostile,
					eu_representative: hostile,
					supervisory_authority_name: hostile
				})
			)
		);
		expect(body).not.toMatch(/<script|<img/i);
		expect(body).toContain('&lt;script>');
	});

	it('does not link an address that is not https or mailto', () => {
		const body = html(
			meta(
				operator({
					privacy_contact: 'javascript:alert(1)',
					supervisory_authority_url: 'http://dpa.example.org',
					dpo_contact: 'data:text/html,x'
				})
			)
		);
		expect(body).not.toMatch(/href="(javascript|data|http):/);
		// The text is still shown, so a person can read what the operator wrote.
		expect(body).toContain('javascript:alert(1)');
	});

	it('keeps the line breaks of a postal address without markup', () => {
		const body = html(meta(operator()));
		expect(body).toMatch(/class="[^"]*address[^"]*"/);
		expect(body).toContain('1 Example Street\n1000 Example City');
	});

	it('shows a name with a joiner byte for byte, in a Persian and a Hindi value', () => {
		// A half space inside a Persian word, and a conjunct of Hindi made with a joiner: stripping
		// either would misspell the name, so the page keeps them and leaves the direction to the text.
		const persian = '\u0645\u06CC\u200C\u0634\u0648\u062F';
		const hindi = '\u0915\u094D\u200D\u0937';
		const ivs = '\u845B\u{E0100}';
		const rows = operatorRows(
			operator({ name: persian, country: hindi, supervisory_authority_name: ivs })
		);
		expect(rows.find((r) => r.label === 'Operator')?.text).toBe(persian);
		expect(rows.find((r) => r.label === 'Country')?.text).toBe(hindi);
		expect(rows.find((r) => r.label === 'Supervisory authority')?.text).toBe(ivs);
		const body = html(meta(operator({ name: persian, country: hindi })));
		expect(body).toContain(persian);
		expect(body).toContain(hindi);
		expect(body).toMatch(/<dd[^>]*dir="auto"[^>]*>\s*\u0645/);
	});
});
