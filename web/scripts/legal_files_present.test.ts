import { existsSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { LEGAL_FILES, releaseProblems } from './build-release.mjs';
import { parseMarkdown } from '../src/lib/legal/markdown.ts';

const root = new URL('..', import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1');

describe('the legal files the app ships with', () => {
	it.each(['terms', 'privacy', 'imprint', 'contact'])('%s.md is present and not empty', (name) => {
		const path = new URL(`../src/content/legal/${name}.md`, import.meta.url);
		expect(existsSync(path)).toBe(true);
		expect(readFileSync(path, 'utf8').trim().length).toBeGreaterThan(0);
	});

	it('the release check names exactly these four files', () => {
		expect(LEGAL_FILES.map((f: string) => f.replaceAll('\\', '/'))).toEqual([
			'src/content/legal/terms.md',
			'src/content/legal/privacy.md',
			'src/content/legal/imprint.md',
			'src/content/legal/contact.md'
		]);
	});

	it('the tree as it ships holds no placeholder, because the operator is named in the server configuration', () => {
		expect(releaseProblems(root, { SN_SOURCE_URL: 'https://example.org/src' })).toEqual([]);
	});

	it('the terms have the section the feed screens link to, saying what each mode uses and records', () => {
		const blocks = parseMarkdown(
			readFileSync(new URL('../src/content/legal/terms.md', import.meta.url), 'utf8')
		);
		const at = blocks.findIndex((b) => b.type === 'heading' && b.id === 'feed-modes');
		expect(at).toBeGreaterThanOrEqual(0);
		const section = JSON.stringify(blocks.slice(at, at + 12));
		for (const word of ['Ranked', 'Newest first', 'Popular', 'record'])
			expect(section).toContain(word);
	});

	it('the contact page names both contact points of the DSA', () => {
		const text = readFileSync(new URL('../src/content/legal/contact.md', import.meta.url), 'utf8');
		expect(text).toMatch(/authorit/i);
		expect(text).toMatch(/recipients of the service|users of the service|people who use/i);
	});

	it('each file shows the operator from /meta, not a name written into the file', () => {
		for (const name of ['terms', 'privacy', 'imprint', 'contact']) {
			const text = readFileSync(
				new URL(`../src/content/legal/${name}.md`, import.meta.url),
				'utf8'
			);
			expect(text, name).toContain('{{operator}}');
		}
	});

	it('a README tells the operator what each file must hold', () => {
		const readme = readFileSync(new URL('../src/content/legal/README.md', import.meta.url), 'utf8');
		for (const name of ['terms.md', 'privacy.md', 'imprint.md', 'contact.md', 'feed-modes'])
			expect(readme).toContain(name);
	});
});
