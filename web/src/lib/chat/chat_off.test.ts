// Where the server does not serve chat (GET /meta says chat_enabled false) the chat screens open
// nothing and say so in one plain sentence. Before this, /chat sent the user to add the browser as
// a device and then showed "You cannot message this person." with no person named (found in a review).
// Read as text, since the tests run without a DOM; the screens are measured in the demo's chat off
// pass.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { WORDS } from './words.ts';

const layout = readFileSync(
	fileURLToPath(new URL('../../routes/(app)/chat/+layout.svelte', import.meta.url)),
	'utf8'
);

describe('chat where the server does not serve it', () => {
	it('says one plain sentence that names no person and no device', () => {
		expect(WORDS.chatOff).toBe('Chat is not available.');
		expect(WORDS.chatOff).not.toMatch(/person|device|browser|message/i);
		expect(WORDS.chatOff).not.toMatch(/[-–—]/);
	});

	it('shows it before anything else when GET /meta says chat is off', () => {
		expect(layout).toMatch(
			/\{#if served === false\}\s*<p class="note" role="status">\{WORDS\.chatOff\}<\/p>/
		);
	});

	it('opens no chat until GET /meta has said chat is served', () => {
		expect(layout).toMatch(/if \(served === true\) void syncChat\(userId, ownKey\);/);
		expect(layout).not.toMatch(/\n\t\tvoid syncChat\(userId, ownKey\);/);
	});

	it('treats a server that cannot be reached as one that serves chat, so the screens keep their own errors', () => {
		expect(layout).toMatch(/served = m \? m\.chat_enabled : true/);
	});
});
describe('the Instants entry on the chat inbox', () => {
	const inbox = readFileSync(
		fileURLToPath(new URL('../../routes/(app)/chat/Inbox.svelte', import.meta.url)),
		'utf8'
	);

	it('is the first row of the inbox, below the place held for the notes tray', () => {
		expect(inbox.indexOf('<InstantsEntry />')).toBeGreaterThan(
			inbox.indexOf('data-slot="inbox-tray"')
		);
		expect(inbox).not.toMatch(/data-slot="inbox-tray">[^<]*<InstantsEntry/);
	});

	it('is drawn by the layout above the chat gate while the inbox is not shown', () => {
		const entry = layout.indexOf('<InstantsEntry />');
		expect(entry).toBeGreaterThan(-1);
		expect(entry).toBeLessThan(layout.indexOf('{#if served === false}'));
		expect(layout).toContain('{#if atInbox && !inboxReady}<InstantsEntry />{/if}');
	});
});
