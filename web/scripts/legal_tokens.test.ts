import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { legalTokenProblems, legalTokens } from './legal-tokens.ts';

function folder(files: Record<string, string>): string {
	const dir = mkdtempSync(join(tmpdir(), 'legal-tokens-'));
	mkdirSync(join(dir, 'src', 'content', 'legal'), { recursive: true });
	for (const [name, text] of Object.entries(files))
		writeFileSync(join(dir, 'src', 'content', 'legal', name), text);
	return dir;
}

describe('the build and the legal tokens', () => {
	it('finds no problem in files whose tokens are all known', () => {
		const dir = folder({
			'a.md': '# A\n\n{{operator}}\n\nWait {{deletion_grace_days}}, age {{min_age}}.\n'
		});
		expect(legalTokenProblems(dir)).toEqual([]);
	});

	it('names the file and the token that is not known', () => {
		const dir = folder({
			'a.md': '# A\n\nWait {{deletion_grace_dayz}}.\n',
			'b.md': 'fine {{min_age}}\n',
			'README.md': 'The files may hold {{any_token}} in the README, which is not a page.\n'
		});
		const problems = legalTokenProblems(dir);
		expect(problems).toHaveLength(1);
		expect(problems[0]).toContain('a.md');
		expect(problems[0]).toContain('deletion_grace_dayz');
	});

	it('is a plugin that stops the build at its start', () => {
		const dir = folder({ 'a.md': '{{nope_days}}\n' });
		const plugin = legalTokens(dir);
		expect(plugin.name).toBe('legal-tokens');
		const start = plugin.buildStart as unknown as (this: unknown) => void;
		expect(() =>
			start.call({
				error: (m: string) => {
					throw new Error(m);
				}
			})
		).toThrow('nope_days');
		const fine = legalTokens(folder({ 'a.md': '{{min_age}}\n' }));
		expect(() => (fine.buildStart as unknown as (this: unknown) => void).call({})).not.toThrow();
	});
});
