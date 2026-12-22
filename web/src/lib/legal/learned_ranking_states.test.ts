import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Meta } from '#lib/api/types.ts';
import RankedIntro from '#lib/components/RankedIntro.svelte';
import { legalMeta } from '../../../test/fixtures/legal_meta.ts';
import LegalDocument from './LegalDocument.svelte';

// What the pages say in the three states of learned ranking: never configured, configured with a
// model that orders the feeds, and configured while no model does (its files missing, or past the
// days the operator keeps them). In the third state the feed is newest first and Reels are popular
// (crates/sn-feed), so the pages must not say a model orders anything, and must go on saying how
// long the files stay.

const read = (name: string) =>
	readFileSync(new URL(`../../content/legal/${name}.md`, import.meta.url), 'utf8');
const sources = { terms: read('terms'), privacy: read('privacy') };

const text = (body: string) =>
	body
		.replace(/<!--.*?-->/g, '')
		.replace(/<[^>]+>/g, ' ')
		.replace(/\s+/g, ' ');
const page = (name: keyof typeof sources, meta: Meta) =>
	text(render(LegalDocument, { props: { source: sources[name], meta } }).body);
const intro = (meta: Meta) =>
	text(render(RankedIntro, { props: { onclose: () => {}, meta } }).body);

const off = legalMeta({ rank_stage2: false, rank_configured: false });
const on = legalMeta({ rank_stage2: true, rank_configured: true, rank_records_days: 33 });
const down = legalMeta({ rank_stage2: false, rank_configured: true, rank_records_days: 33 });

const FALLBACK =
	'your feed shows the newest posts first and your Reels are ordered by likes, comments, completed views and age';
const INPUTS = 'watched to the end, liked, commented on or shared';
const NO_RECORDS = 'While no model is in use, Ranked keeps no record';
const RECORDS = ['While you use Ranked', 'records each post shown to you'];

describe('configured, with no model ordering the feeds', () => {
	const privacy = page('privacy', down);
	const terms = page('terms', down);

	it('says the feed is newest first and Reels are popular, and no model orders anything', () => {
		expect(privacy).toContain(FALLBACK);
		expect(terms).toContain('no model is in use now');
		for (const body of [privacy, terms, intro(down)]) {
			expect(body).not.toMatch(/orders your feed and your Reels with models/);
			expect(body).not.toMatch(/ordered by a model trained/);
			expect(body).not.toContain('Ranked orders your feed by the likes');
			expect(body).not.toContain('{{');
			expect(body).not.toContain('undefined');
		}
	});

	it('says Ranked keeps no records about you while no model is in use, and no record is described', () => {
		for (const body of [privacy, terms, intro(down)]) {
			expect(body).toContain(NO_RECORDS);
			for (const said of RECORDS) expect(body).not.toContain(said);
			expect(body).not.toContain('the app keeps a record of each post it shows you');
			expect(body).not.toContain('The record is kept');
		}
		expect(privacy).toContain('Ranked keeps no records about you');
		expect(terms).not.toContain('how many followers its author has');
	});

	it('keeps the retention and erasure sentences about the files', () => {
		for (const body of [privacy, terms, intro(down)]) {
			expect(body).toContain('33 days');
			expect(body).toContain('training files');
		}
		expect(privacy).toContain('It does not hold your profile made from the posts you watched');
	});

	it('shows the extra bases to object to', () => {
		expect(privacy).toContain('the models and the profile made from them');
	});
});

describe('a model orders the feeds', () => {
	const privacy = page('privacy', on);
	const terms = page('terms', on);

	it('says how the age of the files is measured and checked, and what follows', () => {
		for (const body of [privacy, terms]) {
			expect(body).toContain('oldest of');
			expect(body).toContain('33 days');
		}
		expect(privacy).toContain('checks it at start and on every ranked request');
		expect(privacy).toContain(FALLBACK);
		expect(terms).toContain('stops using the model files once the oldest of them is 33 days old');
	});

	it('says erasure takes effect at the next rebuild and the server stops using the files by then', () => {
		for (const body of [privacy, terms, intro(on)]) {
			expect(body).toContain('until then the server may still hold your profile');
			expect(body).toContain('stops using every file at most 33 days after they were built');
			expect(body).not.toMatch(/gone at most/);
		}
		expect(privacy).toContain('leaves you out of the next rebuild');
	});

	it('names every input of the profile and no other', () => {
		for (const body of [privacy, terms, intro(on)]) {
			expect(body).toContain(`profile made from the posts you ${INPUTS}`);
			expect(body).not.toContain('profile of what you watched');
		}
		expect(privacy).toContain('marked as not interested is kept out of the profile');
	});

	it('says the profile is made again from existing records until they are old', () => {
		expect(privacy).toContain(
			'it is made again from your existing records at each rebuild until those records are 90 days old'
		);
		expect(privacy).not.toContain('though it stays until the next rebuild');
	});

	it('says Ranked uses the model for the feed and Reels in the first run explanation', () => {
		expect(intro(on)).toContain('to rank your feed and Reels with the model');
	});

	it('lists the bases to object to for the models and the profile', () => {
		expect(privacy).toContain('the models and the profile made from them');
	});
});

describe('the pages name no saving', () => {
	it('says nothing is saved or saves anything in any state', () => {
		for (const meta of [off, on, down]) {
			for (const body of [page('privacy', meta), page('terms', meta), intro(meta)]) {
				expect(body).not.toMatch(/shared or saved|shares, saves|\bsaves\b|posts you saved/);
			}
		}
	});
});

describe('where records are made, the pages describe them', () => {
	it('keeps the record sentences when no model is configured and when one orders the feeds', () => {
		for (const meta of [off, on]) {
			expect(page('terms', meta)).toContain('While you use Ranked');
			expect(page('terms', meta)).toContain('how many followers its author has');
			expect(page('privacy', meta)).toContain('records each post shown to you');
			expect(intro(meta)).toContain('keeps a record of each post it shows you');
			expect(page('terms', meta)).not.toContain(NO_RECORDS);
			expect(page('privacy', meta)).not.toContain(NO_RECORDS);
			expect(intro(meta)).not.toContain(NO_RECORDS);
		}
	});
});

describe('never configured', () => {
	it('names no model, no profile, no files and no extra basis', () => {
		for (const body of [page('privacy', off), page('terms', off), intro(off)]) {
			expect(body).not.toMatch(
				/profile made from|training files|model files|ordered by a model|no model is in use/
			);
			expect(body).not.toContain('{{');
		}
		expect(page('privacy', off)).toContain('Ranked orders your feed by the likes');
	});
});

describe('the notice states only what the code keeps', () => {
	it('says the current state of each chat membership, not its history', () => {
		const privacy = page('privacy', off);
		expect(privacy).toContain('the current state of each membership');
		expect(privacy).not.toContain('how each membership changed');
	});

	it('says the operator names the safeguard in the block', () => {
		expect(page('privacy', off)).toContain('the operator names the safeguard used in the block');
	});
});
