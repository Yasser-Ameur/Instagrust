// What keeps a list of rows with actions from moving under a finger (a double tap): the
// markup and style of the three lists, read as text, since the tests run without a DOM. The
// behaviour of the guard itself is in follow_requests.test.ts, people.test.ts and followers.test.ts.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const read = (path: string): string => readFileSync(new URL(path, import.meta.url), 'utf8');
const LISTS = {
	'follow requests': read('../components/FollowRequests.svelte'),
	'blocks and mutes': read('../components/PeopleList.svelte')
};

describe.each(Object.entries(LISTS))('the list of %s', (_name, source) => {
	it('ignores taps with aria-disabled, which changes no layout, and not with a removed button', () => {
		expect(source).toMatch(/aria-disabled=\{\s*locked \|\| row\.busy \? 'true' : undefined\s*\}/);
		expect(source).not.toMatch(/(?<!aria-)disabled=\{(locked|row\.busy)/);
	});

	it('asks the control before acting, so a held list does nothing', () => {
		expect(source).toMatch(/if \(control\.locked\(\)\) return;/);
	});

	it('keeps every row in its each block and never filters one out', () => {
		expect(source).toMatch(/\{#each items as row \(row\.user\.id\)\}/);
		expect(source).not.toMatch(/items\.filter|items = items\./);
	});

	it('reserves the room of the sentence that arrives, or says it unseen, so it moves nothing', () => {
		expect(source).toMatch(
			/\.live \{[^}]*min-block-size: 4\.5em|\.status \{[^}]*clip-path: inset\(50%\)/
		);
		expect(source).not.toMatch(/\.status:empty \{\s*display: none/);
	});

	it('shows a name inside bdi, so a bidi mark in it reorders nothing outside', () => {
		expect(source).toContain('<bdi>{shown}</bdi>');
		expect(source).not.toContain('dir="auto">{shown}');
	});

	it('keeps the actions beside the row in one line, so a settled row is as tall as an open one', () => {
		expect(source).toMatch(/\.actions \{[^}]*flex-wrap: nowrap|\.settled \{[^}]*min-block-size/s);
	});
});

describe('the own list of followers', () => {
	const source = read('../../routes/(app)/u/[username]/UserList.svelte');

	it('removes with aria-disabled taps, a kept row and a sentence that takes no room', () => {
		expect(source).toMatch(
			/aria-disabled=\{\s*locked \|\| removing === user\.id \? 'true' : undefined\s*\}/
		);
		expect(source).toMatch(/if \(removal\.locked\(\)\) return;/);
		// The regions reserve no height under the owner link: an arriving sentence is fixed above the bar.
		expect(source).not.toMatch(/\.live \{[^}]*min-block-size/);
		expect(source).toMatch(/\.live \{[^}]*position: fixed;[\s\S]*\.live p:not\(:empty\)/);
		expect(source).toContain('removedIds.includes(user.id)');
		expect(source).not.toMatch(/users = users\.filter/);
	});

	it('offers Remove only on the own list of followers', () => {
		expect(source).toMatch(
			/which === 'followers' && !!owner && owner\.user\.id === me\.value\?\.user\.id/
		);
	});
});
