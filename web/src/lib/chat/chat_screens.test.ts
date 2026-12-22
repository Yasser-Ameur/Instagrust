// The house rules of the chat screens, read from their source: no raw HTML, names isolated in
// bdi, taps guarded, message text drawn as plain text that wraps and isolates its direction, and
// the composer kept above the phone bar.
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const root = fileURLToPath(new URL('../../routes/(app)/chat', import.meta.url));
const files = (dir: string): string[] =>
	readdirSync(dir).flatMap((f) => {
		const p = join(dir, f);
		return statSync(p).isDirectory() ? files(p) : p.endsWith('.svelte') ? [p] : [];
	});
const source = Object.fromEntries(
	files(decodeURIComponent(root)).map((p) => [p, readFileSync(p, 'utf8')])
);
const all = Object.values(source).join('\n');
const thread = Object.entries(source).find(([p]) => /\[id\].Thread\.svelte$/.test(p))![1];

describe('chat screens', () => {
	it('never writes raw HTML', () => {
		expect(all).not.toMatch(/\{@html/);
		expect(all).not.toMatch(/innerHTML/);
	});
	it('puts every name in bdi', () => {
		expect(all).toMatch(/<bdi>\{listTitle\(c\)\}/);
		expect(thread).toMatch(/<bdi>\{title\}<\/bdi>/);
	});
	it('ignores taps while a call runs, with the shared guard', () => {
		for (const [p, s] of Object.entries(source))
			if (/onclick|onsubmit/.test(s) && !/\+layout/.test(p)) expect(s, p).toMatch(/ActionGuard/);
	});
	it('draws message text as text that wraps and keeps its own direction', () => {
		expect(thread).toMatch(/class="body" dir="auto"/);
		expect(thread).toMatch(/overflow-wrap: anywhere/);
		expect(thread).toMatch(/unicode-bidi: isolate/);
	});
	it('keeps the composer above the phone bar and the keyboard, and the field at 16px', () => {
		expect(thread).toMatch(/inset-block-end: var\(--bar-stuck\)/);
		expect(thread).toMatch(/:root:has\(\.bar\.aside\)/);
		expect(thread).toMatch(/font-size: max\(1rem, 16px\)/);
	});
	it('gives every control a 44 px target', () => {
		expect(thread).toMatch(/min-block-size: var\(--touch\)/);
		expect(all.match(/min-block-size: var\(--touch\)/g)!.length).toBeGreaterThanOrEqual(4);
	});
	it('links the own key sentence to the devices page on the new message and thread screens', () => {
		for (const [p, s] of Object.entries(source))
			if (/new|\[id\].Thread/.test(p)) {
				expect(s, p).toMatch(/refusal.*kind === 'own_key'|refused\?\.kind === 'own_key'/);
				expect(s, p).toMatch(/resolve\('\/\(app\)\/settings\/devices'\)/);
			}
	});
	it('gives a member who is not the admin one Try again button on a stuck group', () => {
		const stuck = thread.slice(thread.indexOf('{#if rec?.stuck'));
		expect(stuck).toMatch(/WORDS\.restartAdmin[\s\S]*?onclick=\{tryAgain\}[\s\S]*?\{\/if\}/);
		expect(thread).toMatch(
			/const tryAgain = \(\) => run\(\(\) => openChat\(userId\)\.tryAgain\(id\)\)/
		);
	});
	it('reserves the room of the own key sentence and its link, so the Message button stays put', () => {
		const page = Object.entries(source).find(([p]) => /chat[\\/]new/.test(p))![1];
		expect(page).toMatch(/\.problem \{[^}]*min-block-size: calc\(3em \+ var\(--touch\)\)/);
	});
	it('lays the warning and the stuck card over the list instead of reserving room for them', () => {
		// A reserved room does not stop the shift; the band hangs from a slot of no height
		// (thread_band.test.ts pins the rules).
		expect(thread).not.toMatch(/class:room[ =]/);
		expect(thread).toMatch(/<div class="slot" aria-live="polite">\s*<div class="band">/);
	});
	it('opens the chat from the layout with the live own key warning', () => {
		const layout = Object.entries(source).find(([p]) => /\+layout/.test(p))![1];
		expect(layout).toMatch(/const ownKey = \(\) => keyWarning\(me\.value\?\.user\.id \?\? null\)/);
		expect(layout).toMatch(/syncChat\(userId, ownKey\)/);
	});
	it('loads the chat only when a chat screen opens: no static import of the core', () => {
		for (const [p, s] of Object.entries(source))
			expect(s, p).not.toMatch(
				/^\s*import (?!type )[^;]*from '#lib\/chat\/(conversations|send|socket|runtime)\.ts'/m
			);
	});
});
