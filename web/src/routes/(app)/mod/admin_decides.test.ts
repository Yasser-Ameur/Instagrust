// A report an admin decides shows no decision form to a moderator: the flag and a sentence instead.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { canDecide } from '#lib/mod/access.ts';

const read = (file: string): string => readFileSync(new URL(file, import.meta.url), 'utf8');

describe('who may decide a report', () => {
	const item = (decided_by: 'moderator' | 'admin') => ({ decided_by }) as never;

	it('lets a moderator decide what a moderator decides', () => {
		expect(canDecide(item('moderator'), 'moderator')).toBe(true);
	});

	it('does not let a moderator decide what an admin decides', () => {
		expect(canDecide(item('admin'), 'moderator')).toBe(false);
	});

	it('lets an admin decide both', () => {
		expect(canDecide(item('admin'), 'admin')).toBe(true);
		expect(canDecide(item('moderator'), 'admin')).toBe(true);
	});

	it('is wired in the page: no form, the flag and the sentence', () => {
		const source = read('./Report.svelte');
		expect(source).toMatch(/\{#if canDecide\(item, me\.value\?\.role\)\}/);
		expect(source).toMatch(/MOD_TEXT\.adminOnly/);
	});
});
