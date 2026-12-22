// Fails when a file name is spelled with a different case than the import or include that names it,
// or when two tracked paths differ only in case. Windows and macOS read such a name fine; the
// Linux runner does not. Run from anywhere: node scripts/ci-check-case.mjs
//
// Checked: relative, `#lib/` and `$lib/` specifiers in web/ (ts, js, mjs, svelte, css) and the
// string of `include_str!`, `include_bytes!`, `include!` and `#[path = ...]` in Rust files. A
// specifier that resolves to no tracked file at all is left alone (generated files, packages,
// the gitignored wasm module); only a case-insensitive hit that is not an exact hit is an error.
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { posix } from 'node:path';

const root = execFileSync('git', ['rev-parse', '--show-toplevel'], { encoding: 'utf8' }).trim();
const tracked = execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8' })
	.split('\0')
	.filter(Boolean);
const exact = new Set(tracked);
const lower = new Map();
const problems = [];

for (const path of tracked) {
	const key = path.toLowerCase();
	const other = lower.get(key);
	if (other !== undefined && other !== path) {
		problems.push(`two tracked paths differ only in case: ${other} and ${path}`);
	}
	lower.set(key, path);
}

// Directories count too: `./Lib/x` is wrong when the folder is `lib`.
const dirs = new Set();
for (const path of tracked) {
	for (let d = posix.dirname(path); d !== '.' && !dirs.has(d); d = posix.dirname(d)) dirs.add(d);
}
const lowerDirs = new Map([...dirs].map((d) => [d.toLowerCase(), d]));

const WEB_EXT = ['', '.ts', '.js', '.mjs', '.svelte', '.json', '.css', '.svelte.ts', '.svelte.js', '.d.ts'];
const INDEX = ['/index.ts', '/index.js', '/index.mjs', '/index.svelte'];

/** Returns undefined when `path` resolves exactly, a message when only its case is wrong, null when it resolves to nothing tracked. */
function resolve(path) {
	for (const ext of WEB_EXT) if (exact.has(path + ext)) return undefined;
	for (const ix of INDEX) if (exact.has(path + ix)) return undefined;
	if (dirs.has(path)) return undefined;
	for (const ext of WEB_EXT) {
		const hit = lower.get((path + ext).toLowerCase());
		if (hit !== undefined) return hit;
	}
	for (const ix of INDEX) {
		const hit = lower.get((path + ix).toLowerCase());
		if (hit !== undefined) return hit;
	}
	const dir = lowerDirs.get(path.toLowerCase());
	if (dir !== undefined) return dir;
	return null;
}

function check(file, spec) {
	const clean = spec.replace(/[?#].*$/, '');
	let target;
	if (clean.startsWith('./') || clean.startsWith('../')) target = posix.normalize(posix.join(posix.dirname(file), clean));
	else if (clean.startsWith('#lib/') || clean.startsWith('$lib/')) target = `web/src/lib/${clean.slice(5)}`;
	else return;
	const verdict = resolve(target);
	if (typeof verdict === 'string') problems.push(`${file}: '${spec}' names ${target} but the file is ${verdict}`);
}

const SPEC = [
	/\bfrom\s*['"]([^'"\n]+)['"]/g,
	/\bimport\s*\(\s*['"]([^'"\n]+)['"]/g,
	/\bimport\s+['"]([^'"\n]+)['"]/g,
	/\bnew\s+URL\(\s*['"]([^'"\n]+)['"]/g,
	/@import\s+(?:url\()?['"]([^'"\n]+)['"]/g
];

for (const file of tracked) {
	if (/^web\/.*\.(ts|js|mjs|svelte|css)$/.test(file)) {
		const text = readFileSync(`${root}/${file}`, 'utf8');
		for (const re of SPEC) for (const m of text.matchAll(re)) check(file, m[1]);
	} else if (file.endsWith('.rs')) {
		const text = readFileSync(`${root}/${file}`, 'utf8');
		const re = /\binclude(?:_str|_bytes)?!\(\s*"([^"\n]+)"|#\[path\s*=\s*"([^"\n]+)"\]/g;
		for (const m of text.matchAll(re)) {
			const spec = m[1] ?? m[2];
			if (spec.includes('OUT_DIR') || spec.includes('env!')) continue;
			const target = posix.normalize(posix.join(posix.dirname(file), spec));
			const verdict = resolve(target);
			if (typeof verdict === 'string') problems.push(`${file}: '${spec}' names ${target} but the file is ${verdict}`);
		}
	}
}

if (problems.length > 0) {
	console.error(problems.join('\n'));
	console.error(`${problems.length} case problem(s)`);
	process.exit(1);
}
console.log(`file name case check passed (${tracked.length} tracked files)`);
