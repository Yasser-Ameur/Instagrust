import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { Meta } from '#lib/api/types.ts';
import RankedIntro from '#lib/components/RankedIntro.svelte';
import { legalMeta } from '../../../test/fixtures/legal_meta.ts';
import LegalDocument from './LegalDocument.svelte';

// What the pages, the table of legal bases and the first run explanation say about how Ranked
// orders a feed, for an instance that has learned ranking off and one that has it on. The words
// follow what the server does (crates/sn-feed): with it off Ranked scores a post by its counts and
// age and reads a viewer's records only to log them; with it on a model trained on the records
// orders the feed and Reels also uses a profile of what the viewer watched.

const read = (name: string) =>
	readFileSync(new URL(`../../content/legal/${name}.md`, import.meta.url), 'utf8');
const sources = { terms: read('terms'), privacy: read('privacy') };

const page = (name: keyof typeof sources, meta: Meta) =>
	render(LegalDocument, { props: { source: sources[name], meta } })
		.body.replace(/<!--.*?-->/g, '')
		.replace(/<[^>]+>/g, ' ')
		.replace(/\s+/g, ' ');

const off = legalMeta({ rank_stage2: false });
const on = legalMeta({ rank_stage2: true, rank_records_days: 33 });

const COUNTS = 'likes, comments, completed views and age';

describe('with learned ranking off', () => {
	const privacy = page('privacy', off);
	const terms = page('terms', off);

	it('says Ranked orders by counts and age, and that the records only train later versions', () => {
		expect(privacy).toContain(`Ranked orders your feed by the ${COUNTS} of each post.`);
		expect(privacy).toContain(
			'The records described above are kept to train later versions of the ranking. Ranked decides nothing else about you.'
		);
		expect(terms).toContain('used to train later versions of the ranking');
		expect(terms).not.toContain('to rank your feed and');
		expect(terms).toContain('same reels in the same order as Ranked');
	});

	it('says nothing of a model, a profile or the days their files are kept', () => {
		for (const text of [privacy, terms]) {
			expect(text).not.toMatch(/profile of what you watched|trained on|model files/);
			expect(text).not.toContain('{{');
			expect(text).not.toContain('undefined');
		}
	});
});

describe('with learned ranking on', () => {
	const privacy = page('privacy', on);
	const terms = page('terms', on);

	it('says a model trained on the records orders the feed, and Reels uses a profile too', () => {
		expect(terms).toMatch(/ordered by a model trained on the records/);
		expect(terms).toMatch(/profile made from the posts you watched/);
		expect(privacy).toMatch(/profile made from the posts you watched/);
		expect(privacy).toMatch(/orders your feed and your Reels with models trained on the records/);
	});

	it('gives the days the files are kept and how long erasure takes to reach them', () => {
		for (const text of [privacy, terms]) {
			expect(text).toMatch(/at most 33 days/);
			expect(text).toMatch(/at most 33 days after they were built/);
			expect(text).toContain('training files');
		}
		expect(privacy).toMatch(/does not hold your profile made from the posts you watched/);
	});

	it('says what happens when the files are too old', () => {
		expect(terms).toMatch(/the oldest of them is 33 days old/);
		expect(terms).toContain(COUNTS);
	});

	it('says Popular orders by counts and age and uses no records about you', () => {
		expect(terms).toContain(`Popular orders reels by their ${COUNTS}`);
		expect(terms).toContain('uses no records about you');
		expect(terms).not.toContain('same reels in the same order as Ranked');
		expect(terms).not.toContain('to rank your feed and');
	});

	it('follows the days the server gives', () => {
		const other = page('privacy', legalMeta({ rank_stage2: true, rank_records_days: 17 }));
		expect(other).toMatch(/at most 17 days/);
		expect(other).not.toMatch(/at most 33 days/);
		expect(privacy).not.toContain('{{');
	});
});

describe('the table of legal bases', () => {
	it('says Ranked is the default where this instance offers it, and no more than the records', () => {
		const text = page('privacy', off);
		expect(text).toContain('Where this instance offers it, Ranked is the default for adults.');
		expect(text).not.toContain('to rank your feed and');
		expect(text).toContain('to train later versions of the ranking');
	});

	it('names the model and the days its files are kept when learned ranking is on', () => {
		const text = page('privacy', on);
		expect(text).toMatch(/to order your feed and Reels with models trained on them/);
		expect(text).toMatch(/kept at most 33 days/);
	});
});

describe('the first run explanation', () => {
	const intro = (meta: Meta) =>
		render(RankedIntro, { props: { onclose: () => {}, meta } })
			.body.replace(/<!--.*?-->/g, '')
			.replace(/<[^>]+>/g, ' ')
			.replace(/\s+/g, ' ');

	it('says counts and age, and no model, while learned ranking is off', () => {
		const text = intro(off);
		expect(text).toContain('ordered by their likes, comments and completed views');
		expect(text).toContain('The record is kept to train later versions of the ranking.');
		expect(text).toContain('Popular shows the same reels in the same order as Ranked.');
		expect(text).not.toMatch(/model|profile|undefined|\{\{/);
	});

	it('says a model orders the feed, names the profile and the days, while it is on', () => {
		const text = intro(on);
		expect(text).toMatch(/ordered by a model trained on the records/);
		expect(text).toMatch(/profile made from the posts you watched/);
		expect(text).toMatch(/at most 33 days/);
		expect(text).toContain(`Popular orders reels by ${COUNTS} and uses no records about you.`);
		expect(text).not.toContain('same reels in the same order as Ranked');
		expect(text).not.toMatch(/undefined|\{\{/);
	});
});
