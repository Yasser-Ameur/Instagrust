// The screens of a group name, read as source like group_screens.test.ts reads the others (the
// real screens are driven in Chromium by a browser run): a field on the screen
// that makes a group, a rename on the members screen, one line in the thread for each rename, and
// the title drawn by the one helper everywhere.
import { existsSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { GROUP } from './words.ts';

const at = (p: string): string => {
	const file = new URL(`../../${p}`, import.meta.url);
	return existsSync(file) ? readFileSync(file, 'utf8') : '';
};
const create = at('routes/(app)/chat/new/group/+page.svelte');
const members = at('routes/(app)/chat/[id]/members/+page.svelte');
const thread = at('routes/(app)/chat/[id]/Thread.svelte');

describe('the name field when a group is made', () => {
	it('is an optional labelled input whose help says the server never sees the name', () => {
		expect(create).toMatch(/<label for="group-name">\{GROUP\.nameLabel\}<\/label>/);
		expect(create).toMatch(/id="group-name"/);
		expect(create).toMatch(/aria-describedby="group-name-help"/);
		expect(create).toMatch(/id="group-name-help"[^>]*>\{GROUP\.nameHelp\}/);
		expect(GROUP.nameHelp).toMatch(/server never sees/);
	});

	it('is checked on the screen before anything starts, with a sentence for a bad name', () => {
		expect(create).toMatch(/cleanName\(/);
		expect(create).toMatch(/GROUP\.nameWhy\(/);
	});

	it('goes to the chat library as the third argument of start, never to a request of its own', () => {
		expect(create).toMatch(/\.start\(\s*picked\.map\(\(p\) => p\.id\),\s*names,\s*[a-z]/);
		expect(create).not.toMatch(/fetch\(|api\(/);
	});
});

describe('the rename on the members screen', () => {
	it('shows the name, or says there is none, and has a labelled field with a save button', () => {
		expect(members).toMatch(/GROUP\.nameCurrent/);
		expect(members).toMatch(/GROUP\.nameNone/);
		expect(members).toMatch(/<label for="rename-input">\{GROUP\.nameInput\}<\/label>/);
		expect(members).toMatch(/GROUP\.nameSave/);
		expect(members).toMatch(/GROUP\.nameClear/);
		expect(members).toMatch(/openChat\(userId\)\.rename\(/);
	});

	it('words a bad name and a failed save with their own sentences, in the alert line', () => {
		expect(members).toMatch(/GROUP\.nameWhy\(/);
		expect(members).toMatch(/GROUP\.nameFailed/);
	});

	it('says to read the encryption note first when that is what stops the rename', () => {
		expect(members).toMatch(/GROUP\.nameStatement/);
		expect(GROUP.nameStatement).toMatch(/encryption/);
	});

	it('titles itself with the same helper as the list and the thread', () => {
		expect(members).toMatch(/threadTitle\(/);
		expect(members).toMatch(/groupName:/);
	});

	it('keeps every control at 44 px', () => {
		expect(members).toMatch(/\.rename input[\s\S]*min-block-size: var\(--touch\)/);
	});
});

describe('the thread', () => {
	it('titles a group with its name through the helper', () => {
		expect(thread).toMatch(/groupName: t\.rec\.name/);
	});

	it('draws each rename as one centred line with the sender and the time, and never as a bubble', () => {
		expect(thread).toMatch(/m\.kind === 'rename'/);
		expect(thread).toMatch(/GROUP\.named\(/);
		expect(thread).toMatch(/GROUP\.unnamed\(/);
		expect(thread).toMatch(/<time /);
	});

	it('does not draw a name message waiting to be sent as a pending message', () => {
		expect(thread).toMatch(/\.filter\(\(o\) => !o\.control\)/);
	});
});

describe('the red mark on a bad name', () => {
	it('goes when the person types again, on both screens', () => {
		for (const screen of [create, members])
			expect(screen).toMatch(/oninput=\{\(\) => \(nameBad = false\)\}/);
	});
});

describe('the words', () => {
	it('say what a rename line says, and carry no dash', () => {
		expect(GROUP.named('Ana', 'Weekend')).toBe('Ana named the group Weekend');
		expect(GROUP.unnamed('Ana')).toBe('Ana removed the group name');
		for (const s of [
			GROUP.nameLabel,
			GROUP.nameHelp,
			GROUP.nameFailed,
			GROUP.nameWhy('long'),
			GROUP.nameWhy('control'),
			GROUP.nameWhy('invisible'),
			GROUP.nameWhy(undefined)
		])
			expect(s).not.toMatch(/[–—]|\s-\s|--/);
	});
});
