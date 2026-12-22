// A bidi override or isolate character in a display name must not reorder anything outside the
// name. Every name the safety screens show is wrapped in bdi, and a name placed in a sentence in
// the isolate marks of Unicode.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { UserBrief } from '#lib/api/types.ts';
import UserRow from '#lib/feed/UserRow.svelte';
import { confirmBlock, isolate, muted } from './sentences.ts';

const RLO = '‮';
const user = (name: string): UserBrief => ({
	id: '5',
	username: 'ada_l',
	display_name: name,
	avatar: null,
	is_private: false
});
const read = (path: string): string => readFileSync(new URL(path, import.meta.url), 'utf8');

describe('a display name with an override character', () => {
	it('sits inside bdi in a row of a list', () => {
		const body = render(UserRow, { props: { user: user(`${RLO}evil`) } }).body.replace(
			/<!--.*?-->/g,
			''
		);
		expect(body).toContain(`<bdi>${RLO}evil</bdi>`);
		expect(body).not.toContain('dir="auto"');
	});

	it('is wrapped in the safety lists, the profile name and the menu label', () => {
		for (const file of ['../components/FollowRequests.svelte', '../components/PeopleList.svelte'])
			expect(read(file)).toContain('<bdi>{shown}</bdi>');
		// The profile shows the display name under the counts, in bdi, and the username in the heading.
		expect(read('../../routes/(app)/u/[username]/+page.svelte')).toMatch(
			/<p class="display" dir="auto"><bdi>\{shownName\}<\/bdi><\/p>/
		);
		expect(read('../components/ProfileMenu.svelte')).toContain('aria-label={isolate(name)}');
	});

	it('is placed in a sentence between the isolate marks, which close any override inside it', () => {
		expect(isolate(`${RLO}evil`)).toBe(`⁨${RLO}evil⁩`);
		expect(muted(isolate(`${RLO}evil`))).toBe(
			`⁨${RLO}evil⁩ is muted. Their posts leave your feeds.`
		);
		expect(confirmBlock(isolate('x'))).toContain('⁨x⁩ is not told');
	});
});
