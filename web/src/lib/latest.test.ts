import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { Latest } from './latest.ts';

const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), 'utf8');

describe('the newest read of a picture', () => {
	it('is the only one that may still make a picture', () => {
		const latest = new Latest();
		const first = latest.start();
		const second = latest.start();
		expect(latest.is(first)).toBe(false);
		expect(latest.is(second)).toBe(true);
	});

	it('is nobody once the page goes away', () => {
		const latest = new Latest();
		const read = latest.start();
		latest.cancel();
		expect(latest.is(read)).toBe(false);
	});
});

describe('the pages that hold a photo', () => {
	it('the author archive page makes no object URL after it was left', () => {
		const page = read('../routes/(app)/instants/archive/[id]/+page.svelte');
		expect(page).toContain('latest.cancel()');
		const load = page.slice(page.indexOf('async function loadPhoto'));
		expect(load.indexOf('latest.is(')).toBeGreaterThan(load.indexOf('await loadOwnPhoto'));
		expect(load.indexOf('latest.is(')).toBeLessThan(load.indexOf('photoUrl('));
	});

	it('the moderation report builds no photo hold after it was left', () => {
		const page = read('../routes/(app)/mod/Report.svelte');
		expect(page).toContain('latest.cancel()');
		const open = page.slice(page.indexOf('async function open'));
		expect(open.indexOf('latest.is(')).toBeGreaterThan(open.indexOf('await modApi.instant'));
		expect(open.indexOf('latest.is(')).toBeLessThan(open.indexOf('new PhotoHold('));
	});
});
