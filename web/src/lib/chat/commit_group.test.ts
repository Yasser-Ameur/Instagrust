// A commit is for the group of the conversation it came in (DECISIONS Revision 69). The module takes the group from the message, not from the conversation, so a server that
// delivers the commit of another group this device holds, as an envelope of this conversation,
// would have the device apply it and treat the conversation as moved on. The answer's group id is
// checked against the conversation's own, and a commit of another group is refused.
//
// These tests run on the fake sn-mls module (chat-fakes.ts).
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Envelope } from '#lib/api/types.ts';
import { chatWorld, closeWorlds } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe('a commit of another group delivered in this conversation', { timeout: 60_000 }, () => {
	it('is refused: the place and the epoch of the conversation stay, and the device asks to rejoin', async () => {
		const w = await chatWorld();
		const first = w.hub.peerStartsDirect(w.bob);
		const second = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(first);
		await w.chat.accept(second);
		// A genuine commit of the second group, shown as the next envelope of the first.
		w.bob.commit(second, (c, g) => c.self_update(g));
		const foreign = w.hub.conv(second).messages.at(-1)!.mls_message;
		w.bob.commit(first, (c, g) => c.self_update(g));
		w.hub.tamperEnvelope = (e: Envelope) =>
			e.conversation_id === first && e.content_type === 'commit'
				? { ...e, mls_message: foreign }
				: e;
		const before = await w.chat.rec(first);
		await w.chat.catchUp(first);
		const rec = await w.chat.rec(first);
		expect(rec.warning).not.toBeNull();
		expect(rec.rejoin).not.toBe('none');
		expect(rec.lastSeq).toBe(before.lastSeq);
		expect(rec.epoch).toBe(before.epoch);
	});
});
