import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Meta } from '#lib/api/types.ts';
import { legalMeta } from '../../../test/fixtures/legal_meta.ts';
import LegalDocument from './LegalDocument.svelte';
import OperatorDetails from './OperatorDetails.svelte';

const NEEDS = 'This page needs the server to show its figures. Reload when you are online.';

const withFigures =
	'# Notice\n\nAccounts are erased after {{deletion_grace_days}}.\n\nYou must be {{min_age}} or older.\n';
const noFigures = '# Imprint\n\nPlain text.\n';

// What a person reads: the markup and its class names (which hold digits) are not text.
const text = (body: string) => body.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ');

const html = (source: string, meta: Meta | null | undefined) =>
	render(LegalDocument, { props: { source, meta } })
		.body.replace(/<!--.*?-->/g, '')
		.replace(/\s+/g, ' ');

describe('a legal page that states figures', () => {
	it('shows each figure from the server and no token', () => {
		const body = html(withFigures, legalMeta());
		expect(body).toContain('erased after 21 days');
		expect(body).toContain('You must be 15 or older');
		expect(body).not.toContain('{{');
	});

	it('follows the server when its figures change', () => {
		const body = html(withFigures, legalMeta({ deletion_grace_days: 3, min_age: 18 }));
		expect(body).toContain('erased after 3 days');
		expect(body).toContain('You must be 18 or older');
		expect(body).not.toContain('21 days');
	});

	it('says it needs the server, and shows no figure, when the server did not answer', () => {
		const body = html(withFigures, null);
		expect(body).toContain(NEEDS);
		expect(text(body)).not.toMatch(/\d/);
		expect(body).not.toContain('{{');
		expect(body).toContain('<h1');
	});

	it('says it needs the server when the server answers without the figures', () => {
		const body = html(withFigures, legalMeta({ retention: undefined }));
		expect(body).toContain(NEEDS);
		expect(body).not.toContain('{{');
	});

	it('says it is loading, and shows no figure, until the server answers', () => {
		const body = html(withFigures, undefined);
		expect(body).toContain('Loading');
		expect(text(body)).not.toMatch(/\d/);
		expect(body).not.toContain(NEEDS);
	});
});

describe('a legal page without figures', () => {
	it('is shown whatever the server did', () => {
		for (const meta of [null, undefined, legalMeta()]) {
			const body = html(noFigures, meta);
			expect(body).toContain('Plain text.');
			expect(body).not.toContain(NEEDS);
		}
	});
});

describe('the operator block', () => {
	const block = (meta: Meta | null | undefined) =>
		render(OperatorDetails, { props: { meta } }).body.replace(/<!--.*?-->/g, '');

	it('isolates each value of the operator from the text around it', () => {
		const body = block(legalMeta());
		const values = [...body.matchAll(/<dd[^>]*>/g)].map((m) => m[0]);
		expect(values.length).toBeGreaterThan(5);
		for (const dd of values) expect(dd).toContain('dir="auto"');
		expect(body).toContain('Example Association');
	});

	it('shows the transfers, the languages and the processors', () => {
		const body = block(legalMeta());
		expect(body).toContain(
			'The operator states that your data is not sent outside the European Economic Area.'
		);
		expect(body).toContain('English, French');
		expect(body).toContain('Example Hosting Ltd');
	});

	it('shows what the operator wrote about a transfer, not the word none', () => {
		const meta = legalMeta();
		meta.operator = {
			...meta.operator!,
			transfers: 'Backups go to a provider in the United States under standard contractual clauses.'
		};
		const body = block(meta);
		expect(body).toContain('standard contractual clauses');
		expect(body).not.toContain('not sent outside');
	});

	it('shows the banner when a required row would show nothing, whatever "published" says', () => {
		const meta = legalMeta();
		meta.operator = { ...meta.operator!, published: true, name: '﻿' };
		expect(block(meta)).toContain('has not published its operator details');
		const blank = legalMeta();
		blank.operator = { ...blank.operator!, published: true, country: '​' };
		expect(block(blank)).toContain('has not published its operator details');
		expect(block(legalMeta())).not.toContain('has not published');
	});
});

describe('a legal page with a text for learned ranking', () => {
	const source = [
		'# Notice',
		'',
		'[[no-stage2]] Ranked orders by counts and age.',
		'',
		'[[stage2]] Ranked orders by a model, and the files are kept at most {{rank_records_days}}.',
		'',
		'- always',
		'- [[stage2]] a profile of what you watched'
	].join('\n');

	it('shows the plain text and no braces while learned ranking is off, with no figure for it', () => {
		const body = html(source, legalMeta({ rank_stage2: false }));
		expect(body).toContain('Ranked orders by counts and age.');
		expect(body).not.toContain('by a model');
		expect(body).not.toContain('profile of what you watched');
		expect(body).not.toContain('{{');
		expect(body).not.toContain('undefined');
		expect(body).not.toContain(NEEDS);
	});

	it('shows the learned text with the days the server gave while it is on', () => {
		const body = html(source, legalMeta({ rank_stage2: true, rank_records_days: 14 }));
		expect(body).toContain('files are kept at most 14 days');
		expect(body).toContain('profile of what you watched');
		expect(body).not.toContain('counts and age');
		expect(body).not.toContain('{{');
		const other = html(source, legalMeta({ rank_stage2: true, rank_records_days: 1 }));
		expect(other).toContain('at most 1 day.');
	});

	it('does not show the page while learned ranking is on and the days are missing', () => {
		const body = html(source, legalMeta({ rank_stage2: true, rank_records_days: undefined }));
		expect(body).toContain(NEEDS);
		expect(body).not.toContain('by a model');
	});

	it('treats a server that says nothing about it as off', () => {
		const old = legalMeta();
		delete (old as { rank_stage2?: boolean }).rank_stage2;
		const body = html(source, old);
		expect(body).toContain('counts and age');
		expect(body).not.toContain('{{');
	});
});
