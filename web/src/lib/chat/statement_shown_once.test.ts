// The statement of THREAT-MODEL 7.1 stands before the user's first message (R36) and is not
// shown again once it was seen. The chat refuses to send until then, whatever the screen does, and
// the words are the statement's, character for character.
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, chatWorld, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { openStore } from './store.ts';
import { STATEMENT } from './warnings.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe('the encryption statement', { timeout: 40_000 }, () => {
	it('is the sentence of THREAT-MODEL 7.1, word for word', () => {
		const text = readFileSync(
			new URL('../../../../docs/spec/THREAT-MODEL.md', import.meta.url),
			'utf8'
		);
		const quoted =
			/The sentence shown before a user's first message \(R36\)[^\n]*\n\n> "([^\n]+)"/.exec(
				text
			)?.[1];
		expect(quoted).toBeDefined();
		expect(STATEMENT).toBe(quoted);
	});

	it('is needed before the first message, and the chat refuses to send without it', async () => {
		const w = await chatWorld({ ack: false });
		const { id } = await w.chat.start([BOB], { [BOB]: 'Bob' });
		expect(await w.chat.needsStatement()).toBe(true);
		await expect(w.chat.send(id, 'hi')).rejects.toMatchObject({ kind: 'statement' });
		expect(w.hub.conv(id).messages.filter((m) => m.content_type === 'application')).toHaveLength(0);
	});

	it('is shown once: after it was seen no conversation asks for it again, even after a restart', async () => {
		const w = await chatWorld({ ack: false });
		const first = await w.chat.start([BOB], { [BOB]: 'Bob' });
		await w.chat.acknowledgeStatement();
		expect(await w.chat.needsStatement()).toBe(false);
		await expect(w.chat.send(first.id, 'hi')).resolves.toMatchObject({ state: 'sent' });
		// A second conversation, from another peer, needs nothing more.
		const cara = w.hub.addPeer('7310000000000003', 'Cara');
		const other = w.hub.peerStartsDirect(cara);
		await w.chat.sync();
		await w.chat.accept(other);
		await expect(w.chat.send(other, 'hello')).resolves.toMatchObject({ state: 'sent' });
		// The browser restarts.
		await w.chat.close();
		const again = await Chat.open({ userId: w.user, module: w.module, store: w.store });
		expect(await again.needsStatement()).toBe(false);
		await again.close();
	});

	it('belongs to the user: another user of the same browser sees it again', async () => {
		const w = await chatWorld();
		expect(await w.chat.needsStatement()).toBe(false);
		const other = await openStore('7310000000000009');
		const { statementNeeded } = await import('./warnings.ts');
		expect(await statementNeeded(other)).toBe(true);
		other.close();
	});
});
