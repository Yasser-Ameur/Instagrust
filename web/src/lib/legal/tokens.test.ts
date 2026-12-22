import { readdirSync, readFileSync, existsSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { legalMeta } from '../../../test/fixtures/legal_meta.ts';
import {
	FIGURE_TOKENS,
	FIXED_FIGURES,
	OPTIONAL_TOKENS,
	SLOTS,
	duration,
	fillTokens,
	haveFigures,
	rankConfigured,
	tokensIn,
	unknownTokens
} from './tokens.ts';

const legalDir = new URL('../../content/legal/', import.meta.url);
const sources = ['terms', 'privacy', 'imprint', 'contact'].map(
	(name) => [name, readFileSync(new URL(`${name}.md`, legalDir), 'utf8')] as const
);
const repo = new URL('../../../../', import.meta.url);

describe('a span of days as a person says it', () => {
	it('uses days, and years only for a whole number of them', () => {
		expect(duration(1)).toBe('1 day');
		expect(duration(30)).toBe('30 days');
		expect(duration(90)).toBe('90 days');
		expect(duration(364)).toBe('364 days');
		expect(duration(365)).toBe('1 year');
		expect(duration(730)).toBe('2 years');
		expect(duration(1095)).toBe('3 years');
		expect(duration(1100)).toBe('1100 days');
	});
});

describe('figures from /meta in the text of a legal page', () => {
	it('fills each token from the answer, so the text follows the server', () => {
		const meta = legalMeta();
		expect(fillTokens('Wait {{deletion_grace_days}}.', meta)).toBe('Wait 21 days.');
		expect(fillTokens('{{export_link_days}}', meta)).toBe('5 days');
		expect(fillTokens('{{audit_log_days}}', meta)).toBe('3 years');
		expect(fillTokens('{{report_days}}', meta)).toBe('2 years');
		expect(fillTokens('{{notification_days}}', meta)).toBe('120 days');
		expect(fillTokens('{{evidence_days}}', meta)).toBe('60 days');
		expect(fillTokens('{{chat_message_days}}', meta)).toBe('14 days');
		expect(fillTokens('{{session_days}}', meta)).toBe('45 days');
		expect(fillTokens('{{session_idle_days}}', meta)).toBe('20 days');
		expect(fillTokens('at least {{min_age}}', meta)).toBe('at least 15');
		expect(fillTokens('version {{terms_version}}', meta)).toBe('version 4');
		const other = legalMeta({ min_age: 18, deletion_grace_days: 3 });
		expect(fillTokens('{{min_age}} {{deletion_grace_days}}', other)).toBe('18 3 days');
	});

	it('fills the figures the software fixes, which are not configuration', () => {
		const text = fillTokens('{{feed_record_days}} and {{story_hours}}', legalMeta());
		expect(text).toBe('90 days and 24 hours');
	});

	it('refuses a known token the server did not publish, naming it', () => {
		const bare = legalMeta({ retention: undefined, deletion_grace_days: undefined });
		expect(() => fillTokens('{{export_link_days}}', bare)).toThrow(
			'the server did not publish export_link_days'
		);
		expect(() => fillTokens('{{deletion_grace_days}}', bare)).toThrow(
			'the server did not publish deletion_grace_days'
		);
		// A token the software fixes needs nothing from the server.
		expect(fillTokens('{{story_hours}}', bare)).toBe('24 hours');
	});

	it('refuses a token it does not know, naming it', () => {
		expect(() => fillTokens('{{made_up_days}}', legalMeta())).toThrow('made_up_days');
		expect(unknownTokens('a {{made_up_days}} b {{operator}} c {{min_age}}')).toEqual([
			'made_up_days'
		]);
		expect(tokensIn('{{min_age}} and {{min_age}} and {{story_hours}}')).toEqual([
			'min_age',
			'story_hours'
		]);
	});

	it('fills the days the files of learned ranking are kept, only where the server gave them', () => {
		const on = legalMeta({ rank_stage2: true, rank_records_days: 14 });
		expect(fillTokens('{{rank_records_days}}', on)).toBe('14 days');
		expect(() => fillTokens('{{rank_records_days}}', legalMeta())).toThrow(
			'the server did not publish rank_records_days'
		);
		// Needed only while learned ranking is on.
		expect(haveFigures(legalMeta({ rank_stage2: false, rank_records_days: undefined }))).toBe(true);
		expect(haveFigures(on)).toBe(true);
		expect(haveFigures(legalMeta({ rank_stage2: true, rank_records_days: undefined }))).toBe(false);
		expect(haveFigures(legalMeta({ rank_stage2: true, rank_records_days: 0 }))).toBe(false);
		expect(OPTIONAL_TOKENS).toEqual(['rank_records_days']);
	});

	it('wants the days whenever learned ranking is configured, even while no model orders', () => {
		const down = legalMeta({ rank_stage2: false, rank_configured: true, rank_records_days: 14 });
		expect(haveFigures(down)).toBe(true);
		expect(fillTokens('{{rank_records_days}}', down)).toBe('14 days');
		expect(
			haveFigures(
				legalMeta({ rank_stage2: false, rank_configured: true, rank_records_days: undefined })
			)
		).toBe(false);
		expect(
			haveFigures(
				legalMeta({ rank_stage2: false, rank_configured: false, rank_records_days: undefined })
			)
		).toBe(true);
		expect(rankConfigured(down)).toBe(true);
		expect(rankConfigured(legalMeta({ rank_stage2: true, rank_records_days: 3 }))).toBe(true);
		expect(rankConfigured(legalMeta())).toBe(false);
		expect(rankConfigured(null)).toBe(false);
	});

	it('knows when the answer has no figures to show', () => {
		expect(haveFigures(legalMeta())).toBe(true);
		expect(haveFigures(legalMeta({ retention: undefined }))).toBe(false);
		expect(haveFigures(legalMeta({ deletion_grace_days: undefined }))).toBe(false);
		expect(haveFigures(null)).toBe(false);
		expect(haveFigures(undefined)).toBe(false);
	});
});

describe('the legal files', () => {
	it.each(sources)('%s.md holds no token that is unknown', (_name, text) => {
		expect(unknownTokens(text)).toEqual([]);
	});

	it('every token the build knows is used by some file, so none is left over', () => {
		const used = new Set(sources.flatMap(([, text]) => tokensIn(text)));
		const known = [...FIGURE_TOKENS, ...OPTIONAL_TOKENS, ...Object.keys(FIXED_FIGURES)];
		expect(known.filter((name) => !used.has(name))).toEqual([]);
	});

	it.each(sources)(
		'%s.md types no span of time and no age: each comes from /meta',
		(_name, text) => {
			// Tokens removed, what is left may not state a duration or a minimum age.
			const bare = text.replace(/\{\{[a-z_-]+\}\}/g, '');
			const spans = bare.match(/\b\d+\s*(?:second|minute|hour|day|week|month|year)s?\b/gi);
			expect(spans, 'a typed span of time').toBeNull();
			// A figure spelled out is as typed as one in digits, and so is a count of builds or tries.
			const unit = '(?:second|minute|hour|day|week|month|year)s?';
			const number =
				'(?:one|two|three|four|five|six|seven|eight|nine|ten|twelve|thirty|sixty|ninety)';
			const spelled = bare.match(new RegExp(`\\b${number}\\s+${unit}\\b`, 'gi'));
			expect(spelled, 'a span of time spelled out').toBeNull();
			const counts = bare.match(new RegExp(`\\bnever (?:more|less) than ${number}\\b`, 'gi'));
			expect(counts, 'a count spelled out').toBeNull();
			const ages = [
				...bare.matchAll(/\b(?:at least|aged|under|over|below|older than|younger than)\s+(\d+)\b/gi)
			]
				.map((m) => m[1])
				// 18 is the age of majority, a fact of law and not of this configuration.
				.filter((n) => n !== '18');
			expect(ages, 'a typed age').toEqual([]);
		}
	);

	it('the slots of a whole paragraph are not tokens', () => {
		expect(SLOTS).toEqual(['operator', 'legal-bases', 'not-affiliated']);
	});
});

describe('the figures the software fixes are the ones in its code', () => {
	it.each(Object.entries(FIXED_FIGURES))('%s', (_name, fixed) => {
		const path = new URL(fixed.source, repo);
		expect(existsSync(path), fixed.source).toBe(true);
		expect(readFileSync(path, 'utf8'), `${fixed.source} for ${fixed.text}`).toMatch(fixed.pattern);
	});

	it('the web folder is where the tests expect', () => {
		expect(readdirSync(new URL('crates/', repo)).includes('sn-core')).toBe(true);
	});
});
