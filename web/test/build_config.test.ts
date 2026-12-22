// Builds the current config once into a folder of the test's own and runs the build checks on it,
// so a change to vite.config.ts or the adapter that breaks the output fails here. The test never
// rewrites build/: vite.config.ts reads SN_WEB_OUT.
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll } from 'vitest';
import { describeBuild } from './build_checks.ts';

const web = fileURLToPath(new URL('..', import.meta.url));
const out = mkdtempSync(join(tmpdir(), 'sn-web-build-'));

beforeAll(() => {
	const vite = join(web, 'node_modules', 'vite', 'bin', 'vite.js');
	const result = spawnSync(process.execPath, [vite, 'build'], {
		cwd: web,
		encoding: 'utf8',
		env: { ...process.env, SN_WEB_OUT: out }
	});
	if (result.status !== 0)
		throw new Error(`vite build failed:\n${result.stdout}\n${result.stderr}`);
}, 300_000);

afterAll(() => rmSync(out, { recursive: true, force: true }));

describeBuild('the build config, built into a temporary folder', () => out);
