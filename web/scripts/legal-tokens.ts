// The build stops on a legal token it does not know. The four legal pages are written with
// `{{name}}` where a figure from the server belongs (src/lib/legal/tokens.ts); a misspelt name
// would reach a reader as braces, so it is found here, before anything is built.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Plugin } from 'vite';
import { unknownTokens } from '../src/lib/legal/tokens.ts';

// One sentence for each unknown token, naming its file; empty when every token is known.
export function legalTokenProblems(webRoot: string): string[] {
	const problems: string[] = [];
	const folder = join('src', 'content', 'legal');
	let names: string[] = [];
	try {
		// Every page of the folder; the README describes the pages and is not one.
		names = readdirSync(join(webRoot, folder)).filter(
			(name) => name.endsWith('.md') && name !== 'README.md'
		);
	} catch {
		return problems;
	}
	for (const name of names) {
		const file = join(folder, name);
		const text = readFileSync(join(webRoot, file), 'utf8');
		for (const token of unknownTokens(text))
			problems.push(`${file} has the token {{${token}}}, which this app does not know.`);
	}
	return problems;
}

export function legalTokens(webRoot = fileURLToPath(new URL('..', import.meta.url))): Plugin {
	return {
		name: 'legal-tokens',
		buildStart() {
			const problems = legalTokenProblems(webRoot);
			if (problems.length > 0) this.error(problems.join('\n'));
		}
	};
}
