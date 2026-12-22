// npm run build:wasm: compiles sn-mls to WebAssembly and binds it into web/static/wasm/.
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { REPO_ROOT, missingToolMessage, run, toolPath } from './wasm-tools.mjs';

const bindgen = toolPath(REPO_ROOT, 'wasm-bindgen');
if (!existsSync(bindgen)) {
	console.error(missingToolMessage(bindgen));
	process.exit(1);
}

// Cargo honours CARGO_TARGET_DIR, so the artefact is looked for there when it is set and not empty.
const targetDir = process.env.CARGO_TARGET_DIR || 'target';

run('cargo', [
	'build',
	'--locked',
	'-p',
	'sn-mls',
	'--target',
	'wasm32-unknown-unknown',
	'--release'
]);
run(bindgen, [
	'--target',
	'web',
	'--out-dir',
	'web/static/wasm',
	join(targetDir, 'wasm32-unknown-unknown', 'release', 'sn_mls.wasm')
]);
