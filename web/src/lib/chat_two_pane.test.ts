import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The two pane chat of the wide screens and its empty pane, read from the sources.

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const layout = read('../routes/(app)/chat/+layout.svelte');
const none = read('../routes/(app)/chat/+page.svelte');
const inbox = read('../routes/(app)/chat/Inbox.svelte');
const shell = read('../routes/+layout.svelte');

describe('the two pane chat', () => {
	it('puts the inbox at 350 to 400 px beside the thread from 1024 px', () => {
		expect(layout).toMatch(/@media \(min-width: 1024px\) \{\s*\.split \{\s*display: grid;/);
		expect(layout).toMatch(/grid-template-columns: minmax\(350px, 400px\) minmax\(0, 1fr\);/);
		expect(layout).toMatch(/const WIDE = '\(min-width: 1024px\)';/);
		expect(layout).toMatch(/<Inbox heading=\{atInbox\} \/>/);
	});

	it('shows one of the two on a phone', () => {
		expect(layout).toMatch(/\{#if wide \|\| atInbox\}/);
		expect(layout).toMatch(/\.at-inbox \.detail \{\s*display: none;/);
	});

	it('marks itself so the shell gives it the whole width and no right column', () => {
		expect(layout).toMatch(/class="split split-page"/);
		expect(shell).toMatch(/main:has\(:global\(\.split-page\)\) \{[^}]*max-width: none;/);
	});

	it('says what an empty pane holds: a 96 px chat icon, a title and one button', () => {
		expect(none).toMatch(/<h2 id="none-title">Your messages<\/h2>/);
		expect(none).toMatch(/<a class="send" href="\/chat\/new">Send message<\/a>/);
		expect(none).toMatch(/inline-size: 96px;\s*block-size: 96px;/);
	});

	it('holds the notes tray where the slot for a tray was, under the bar and over the list', () => {
		expect(inbox).toMatch(/import NoteTray from '#lib\/components\/NoteTray\.svelte';/);
		expect(inbox).not.toContain('data-slot="inbox-tray"');
		expect(inbox.indexOf('</PageBar>')).toBeLessThan(inbox.indexOf('<NoteTray />'));
		expect(inbox.indexOf('<NoteTray />')).toBeLessThan(inbox.indexOf('role="alert"'));
	});

	it('leaves the one h1 to the thread while a thread is open', () => {
		expect(inbox).toMatch(/<PageBar \{heading\} align="start"/);
	});
});
