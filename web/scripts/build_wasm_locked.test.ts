import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

describe('build-wasm.mjs', () => {
	it('builds sn-mls with the lockfile as it is', () => {
		const source = readFileSync(new URL('./build-wasm.mjs', import.meta.url), 'utf8');
		const call = /run\('cargo', \[([^\]]*)\]\)/.exec(source)?.[1] ?? '';
		const args = [...call.matchAll(/'([^']*)'/g)].map((m) => m[1]);
		expect(args).toEqual([
			'build',
			'--locked',
			'-p',
			'sn-mls',
			'--target',
			'wasm32-unknown-unknown',
			'--release'
		]);
	});
});
