import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { LEGAL_FILES, releaseProblems } from './build-release.mjs';

const made: string[] = [];
function tree(files: Record<string, string>): string {
	const root = mkdtempSync(join(tmpdir(), 'release-'));
	made.push(root);
	mkdirSync(join(root, 'src', 'content', 'legal'), { recursive: true });
	for (const [name, text] of Object.entries(files)) writeFileSync(join(root, name), text);
	return root;
}
const all = Object.fromEntries(LEGAL_FILES.map((f: string) => [f, 'A finished page.']));
afterEach(() => {
	while (made.length) rmSync(made.pop()!, { recursive: true, force: true });
});

describe('the release build', () => {
	it('passes with the four legal files and a source address', () => {
		expect(releaseProblems(tree(all), { SN_SOURCE_URL: 'https://example.org/src' })).toEqual([]);
	});

	it('fails without SN_SOURCE_URL, and says which variable', () => {
		const problems = releaseProblems(tree(all), {});
		expect(problems).toHaveLength(1);
		expect(problems[0]).toContain('SN_SOURCE_URL');
	});

	it('fails with an empty or blank SN_SOURCE_URL', () => {
		for (const value of ['', '   '])
			expect(releaseProblems(tree(all), { SN_SOURCE_URL: value })[0]).toContain('SN_SOURCE_URL');
	});

	it('fails with an address that is not http or https', () => {
		expect(releaseProblems(tree(all), { SN_SOURCE_URL: 'ftp://x' })[0]).toContain('SN_SOURCE_URL');
	});

	it('fails for a legal file that is missing, and names it', () => {
		const { [LEGAL_FILES[0]]: _gone, ...rest } = all;
		void _gone;
		const problems = releaseProblems(tree(rest), { SN_SOURCE_URL: 'https://example.org' });
		expect(problems).toHaveLength(1);
		expect(problems[0]).toContain('terms.md');
	});

	it('fails for a legal file that is empty or only spaces', () => {
		for (const text of ['', ' \n\t\n']) {
			const problems = releaseProblems(tree({ ...all, [LEGAL_FILES[2]]: text }), {
				SN_SOURCE_URL: 'https://example.org'
			});
			expect(problems).toHaveLength(1);
			expect(problems[0]).toContain('imprint.md');
		}
	});

	it('fails for a legal file that still carries the operator placeholder, and names it', () => {
		for (const text of ['**Operator placeholder.** Replace me.', 'x\n\nOPERATOR PLACEHOLDER\n']) {
			const problems = releaseProblems(tree({ ...all, [LEGAL_FILES[1]]: text }), {
				SN_SOURCE_URL: 'https://example.org'
			});
			expect(problems).toHaveLength(1);
			expect(problems[0]).toContain('privacy.md');
			expect(problems[0]).toContain('placeholder');
		}
	});

	it('no longer refuses a TODO for the owner: the operator is named in the server configuration', () => {
		for (const text of ['A page.\n\n**TODO(owner).** Name the operator.', 'x todo(owner) y']) {
			expect(
				releaseProblems(tree({ ...all, [LEGAL_FILES[1]]: text }), {
					SN_SOURCE_URL: 'https://example.org'
				})
			).toEqual([]);
		}
	});

	it('names every placeholder file, one problem each', () => {
		const files = Object.fromEntries(LEGAL_FILES.map((f: string) => [f, 'Operator placeholder.']));
		const problems = releaseProblems(tree(files), { SN_SOURCE_URL: 'https://example.org' });
		expect(problems).toHaveLength(4);
	});

	it('lists every problem at once', () => {
		expect(releaseProblems(tree({}), {})).toHaveLength(5);
	});

	it('the script exits non-zero without SN_SOURCE_URL before building anything', () => {
		const env = { ...process.env };
		delete env.SN_SOURCE_URL;
		const result = spawnSync(
			process.execPath,
			[new URL('./build-release.mjs', import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1')],
			{
				env,
				encoding: 'utf8',
				timeout: 60_000
			}
		);
		expect(result.status).toBe(1);
		expect(result.stderr).toContain('SN_SOURCE_URL');
		expect(result.stdout).not.toContain('build:wasm');
	});
});
