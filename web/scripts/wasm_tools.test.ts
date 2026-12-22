import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { INSTALL_COMMAND, findOnPath, missingToolMessage, toolPath } from './wasm-tools.mjs';

describe('wasm tools', () => {
	it('names the install command of the build plan', () => {
		expect(INSTALL_COMMAND).toBe(
			'cargo install wasm-bindgen-cli --version 0.2.130 --locked --root .tools'
		);
	});

	it('puts the install command in the missing tool message', () => {
		const path = toolPath('/repo', 'wasm-bindgen', 'linux');
		const message = missingToolMessage(path);
		expect(message).toContain(path);
		expect(message).toContain(INSTALL_COMMAND);
	});

	it('adds .exe on Windows only', () => {
		expect(toolPath('/repo', 'wasm-bindgen', 'win32')).toBe(
			join('/repo', '.tools', 'bin', 'wasm-bindgen.exe')
		);
		expect(toolPath('/repo', 'wasm-bindgen', 'linux')).toBe(
			join('/repo', '.tools', 'bin', 'wasm-bindgen')
		);
	});

	const dir = mkdtempSync(join(tmpdir(), 'wasm-tools-'));
	afterAll(() => rmSync(dir, { recursive: true, force: true }));

	it('finds a driver on PATH and answers null when it is absent', () => {
		writeFileSync(join(dir, 'chromedriver'), '');
		const pathVar = ['', join(dir, 'missing'), dir].join(delimiter);
		expect(findOnPath('chromedriver', pathVar, 'linux')).toBe(join(dir, 'chromedriver'));
		expect(findOnPath('geckodriver', pathVar, 'linux')).toBeNull();
	});
});
