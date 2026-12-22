// Shared by build-wasm.mjs and bench-mls.mjs: where the wasm-bindgen tools live, how to install
// them, and how to run a command from the repository root.
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { delimiter, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// The one command that installs the tools, run once per machine and in CI.
export const INSTALL_COMMAND =
	'cargo install wasm-bindgen-cli --version 0.2.130 --locked --root .tools';

/** The repository root, one level above web/. */
export const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');

/**
 * @param {string} platform
 * @returns {string}
 */
function exeSuffix(platform) {
	return platform === 'win32' ? '.exe' : '';
}

/**
 * The path of a tool installed by INSTALL_COMMAND.
 * @param {string} root
 * @param {string} name
 * @param {string} [platform]
 * @returns {string}
 */
export function toolPath(root, name, platform = process.platform) {
	return join(root, '.tools', 'bin', name + exeSuffix(platform));
}

/**
 * The message printed when a tool is missing: what is missing and the command that installs it.
 * @param {string} path
 * @returns {string}
 */
export function missingToolMessage(path) {
	return `${path} is missing. Install the wasm-bindgen tools from the repository root with:\n  ${INSTALL_COMMAND}`;
}

/**
 * Finds an executable on PATH, or returns null.
 * @param {string} name
 * @param {string} [pathVar]
 * @param {string} [platform]
 * @returns {string | null}
 */
export function findOnPath(name, pathVar = process.env.PATH ?? '', platform = process.platform) {
	for (const dir of pathVar.split(delimiter)) {
		if (dir === '') continue;
		const candidate = join(dir, name + exeSuffix(platform));
		if (existsSync(candidate)) return candidate;
	}
	return null;
}

/**
 * Runs a command from the repository root with inherited output, exiting on failure.
 * @param {string} command
 * @param {string[]} args
 * @param {Record<string, string | undefined>} [env]
 */
export function run(command, args, env = process.env) {
	console.log(`> ${command} ${args.join(' ')}`);
	const result = spawnSync(command, args, { cwd: REPO_ROOT, env, stdio: 'inherit' });
	if (result.error) throw result.error;
	if (result.status !== 0) process.exit(result.status ?? 1);
}
