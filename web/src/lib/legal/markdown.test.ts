import { describe, expect, it } from 'vitest';
import { keepFor, parseMarkdown, safeHref, type Block } from './markdown.ts';

const one = (text: string): Block => {
	const blocks = parseMarkdown(text);
	expect(blocks).toHaveLength(1);
	return blocks[0];
};

describe('headings', () => {
	it('reads levels 1 to 3 and an id written after the text', () => {
		expect(one('## How feeds work {#feed-modes}')).toEqual({
			type: 'heading',
			level: 2,
			id: 'feed-modes',
			inline: [{ type: 'text', text: 'How feeds work' }]
		});
		expect(one('# Terms')).toMatchObject({ type: 'heading', level: 1, id: null });
	});

	it('refuses an id that is not a plain word, and keeps the characters as text', () => {
		expect(one('## A {#bad id}')).toMatchObject({ id: null });
		expect(one('## A {#"><x}')).toMatchObject({ id: null });
	});
});

describe('paragraphs and lists', () => {
	it('joins the lines of a paragraph and splits paragraphs at a blank line', () => {
		expect(parseMarkdown('one\ntwo\n\nthree')).toEqual([
			{ type: 'p', inline: [{ type: 'text', text: 'one two' }] },
			{ type: 'p', inline: [{ type: 'text', text: 'three' }] }
		]);
	});

	it('reads bulleted and numbered lists', () => {
		expect(one('- a\n- b')).toEqual({
			type: 'ul',
			items: [[{ type: 'text', text: 'a' }], [{ type: 'text', text: 'b' }]]
		});
		expect(one('1. a\n2. b')).toMatchObject({ type: 'ol' });
		expect(one('* a')).toMatchObject({ type: 'ul' });
	});

	it('ends a list at a blank line', () => {
		expect(parseMarkdown('- a\n\nafter').map((b) => b.type)).toEqual(['ul', 'p']);
	});
});

describe('emphasis and links', () => {
	it('reads strong and emphasis, nested in a sentence', () => {
		expect(one('a **b** and *c*').type).toBe('p');
		expect((one('a **b** and *c*') as { inline: unknown[] }).inline).toEqual([
			{ type: 'text', text: 'a ' },
			{ type: 'strong', children: [{ type: 'text', text: 'b' }] },
			{ type: 'text', text: ' and ' },
			{ type: 'em', children: [{ type: 'text', text: 'c' }] }
		]);
	});

	it('reads a link with an https, http, mailto or same site address', () => {
		for (const href of [
			'https://a.example/x',
			'http://a.example',
			'mailto:a@b.example',
			'/report'
		]) {
			expect((one(`[go](${href})`) as { inline: unknown[] }).inline).toEqual([
				{ type: 'link', href, children: [{ type: 'text', text: 'go' }] }
			]);
		}
	});

	it('keeps only the words of a link whose address is not safe', () => {
		for (const href of [
			'javascript:alert(1)',
			'JaVaScRiPt:alert(1)',
			'data:text/html,x',
			'//evil.example',
			'vbscript:x',
			' javascript:x',
			'https://a.example/"onmouseover="x'
		]) {
			expect((one(`[go](${href})`) as { inline: unknown[] }).inline).toEqual([
				{ type: 'text', text: 'go' }
			]);
		}
		expect(safeHref('https://ok.example')).toBe('https://ok.example');
		expect(safeHref('ftp://x')).toBeNull();
		expect(safeHref('')).toBeNull();
	});
});

describe('markup in the text', () => {
	it('stays characters: nothing is turned into an element', () => {
		const html = '<script>alert(1)</script> <img src=x onerror=alert(1)> <b>x</b>';
		const p = one(html) as { inline: { type: string; text?: string }[] };
		expect(p.inline).toEqual([{ type: 'text', text: html }]);
	});

	it('has no way to produce raw html', () => {
		const out = JSON.stringify(parseMarkdown('<div>x</div>\n\n[<b>a</b>](https://a.example)'));
		expect(out).not.toContain('"html"');
	});

	it('gives nothing for empty input', () => {
		expect(parseMarkdown('')).toEqual([]);
		expect(parseMarkdown('\n\n  \n')).toEqual([]);
	});
});

describe('a paragraph or a list item that holds for one case only', () => {
	const source = [
		'[[no-stage2]] plain order.',
		'',
		'[[stage2]] learned order.',
		'',
		'- always',
		'- [[stage2]] with a model',
		'- [[no-stage2]] without one',
		'',
		'- [[stage2]] only when learned'
	].join('\n');

	it('reads the marker off the text and keeps the case beside it', () => {
		const blocks = parseMarkdown(source);
		expect(blocks[0]).toEqual({
			type: 'p',
			inline: [{ type: 'text', text: 'plain order.' }],
			when: 'no-stage2'
		});
		expect(blocks[1]).toMatchObject({ type: 'p', when: 'stage2' });
		expect(blocks[2]).toMatchObject({
			type: 'ul',
			items: [
				[{ type: 'text', text: 'always' }],
				[{ type: 'text', text: 'with a model' }],
				[{ type: 'text', text: 'without one' }]
			],
			whens: [null, 'stage2', 'no-stage2']
		});
	});

	it('writes no field for a block with no marker', () => {
		expect(parseMarkdown('- a\n- b')).toEqual([
			{ type: 'ul', items: [[{ type: 'text', text: 'a' }], [{ type: 'text', text: 'b' }]] }
		]);
		expect(parseMarkdown('a')[0]).not.toHaveProperty('when');
	});

	it('keeps the text of the case asked for and drops the other, and a list left empty', () => {
		const on = keepFor(parseMarkdown(source), { stage2: true, configured: true });
		expect(on.map((b) => b.type)).toEqual(['p', 'ul', 'ul']);
		expect(JSON.stringify(on)).toContain('learned order');
		expect(JSON.stringify(on)).not.toContain('plain order');
		expect((on[1] as { items: unknown[] }).items).toHaveLength(2);
		const off = keepFor(parseMarkdown(source), { stage2: false, configured: false });
		expect(off.map((b) => b.type)).toEqual(['p', 'ul']);
		expect(JSON.stringify(off)).toContain('plain order');
		expect(JSON.stringify(off)).not.toContain('learned');
		expect(JSON.stringify(off)).not.toContain('whens');
	});

	it('knows only the cases it names, and a marker it does not know stays as text', () => {
		expect(one('[[other]] text')).toMatchObject({
			inline: [{ type: 'text', text: '[[other]] text' }]
		});
		expect(one('[[other]] text')).not.toHaveProperty('when');
	});
});

describe('the three states of learned ranking', () => {
	const source = [
		'[[unconfigured]] counts and age.',
		'',
		'[[records]] a record of each post.',
		'',
		'[[fallback]] newest first and popular.',
		'',
		'[[stage2]] a model.',
		'',
		'[[configured]] the files are kept.',
		'',
		'[[no-stage2]] no model orders it.'
	].join('\n');
	const shownIn = (flags: { stage2: boolean; configured: boolean }) =>
		keepFor(parseMarkdown(source), flags).map((b) =>
			b.type === 'p' ? (b.inline[0] as { text: string }).text : ''
		);

	it('reads the four extra markers', () => {
		expect(parseMarkdown(source).map((b) => (b.type === 'p' ? b.when : null))).toEqual([
			'unconfigured',
			'records',
			'fallback',
			'stage2',
			'configured',
			'no-stage2'
		]);
	});

	it('shows the plain text of an instance that never configured it', () => {
		expect(shownIn({ stage2: false, configured: false })).toEqual([
			'counts and age.',
			'a record of each post.',
			'no model orders it.'
		]);
	});

	it('shows the fallback and the retention text while it is configured and no model orders', () => {
		expect(shownIn({ stage2: false, configured: true })).toEqual([
			'newest first and popular.',
			'the files are kept.',
			'no model orders it.'
		]);
	});

	it('shows the record text only where records are made, not in the fallback', () => {
		const shown = (flags: { stage2: boolean; configured: boolean }) =>
			shownIn(flags).includes('a record of each post.');
		expect(shown({ stage2: false, configured: false })).toBe(true);
		expect(shown({ stage2: true, configured: true })).toBe(true);
		expect(shown({ stage2: false, configured: true })).toBe(false);
	});

	it('shows the model text and the retention text while a model orders', () => {
		expect(shownIn({ stage2: true, configured: true })).toEqual([
			'a record of each post.',
			'a model.',
			'the files are kept.'
		]);
	});
});
