// npm run build:release: the build an operator ships. It refuses to build unless the four legal
// pages are present, not empty and no longer placeholders, and SN_SOURCE_URL names where the
// source of this version is published (AGPL-3.0 section 13, PRD R52); then it builds the wasm
// module and the app.
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

// The line a legal file carries until the operator writes the page. The operator's own name,
// address and authority are not in these files: they come from the server's configuration, and
// snd refuses to open sign up without them.
const PLACEHOLDER = /operator placeholder/i;

export const LEGAL_FILES = ['terms', 'privacy', 'imprint', 'contact'].map((name) =>
	join('src', 'content', 'legal', `${name}.md`)
);

/**
 * What stops a release build, one sentence each; an empty list means it may go on.
 * @param {string} webRoot the web/ folder
 * @param {Record<string, string | undefined>} env
 * @returns {string[]}
 */
export function releaseProblems(webRoot, env) {
	const problems = [];
	const source = (env.SN_SOURCE_URL ?? '').trim();
	if (source === '') {
		problems.push(
			'SN_SOURCE_URL is not set. Set it to the address where the source of this version is published.'
		);
	} else if (!/^https?:\/\/[^\s]+$/.test(source)) {
		problems.push(`SN_SOURCE_URL must be an http or https address, got ${JSON.stringify(source)}.`);
	}
	for (const file of LEGAL_FILES) {
		let text = '';
		try {
			text = readFileSync(join(webRoot, file), 'utf8');
		} catch {
			problems.push(`${file} is missing. Write it before a release build.`);
			continue;
		}
		if (text.trim() === '') problems.push(`${file} is empty. Write it before a release build.`);
		else if (PLACEHOLDER.test(text))
			problems.push(
				`${file} still carries the operator placeholder. Write the page and delete that line before a release build.`
			);
	}
	return problems;
}

const here = fileURLToPath(new URL('..', import.meta.url));

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
	const problems = releaseProblems(here, process.env);
	if (problems.length > 0) {
		for (const problem of problems) console.error(problem);
		process.exit(1);
	}
	// npm is a batch file on Windows, which Node starts only through a shell.
	for (const script of ['build:wasm', 'build']) {
		const command = `npm run ${script}`;
		console.log(`> ${command}`);
		const result = spawnSync(command, {
			cwd: here,
			env: process.env,
			stdio: 'inherit',
			shell: true
		});
		if (result.error) throw result.error;
		if (result.status !== 0) process.exit(result.status ?? 1);
	}
}
