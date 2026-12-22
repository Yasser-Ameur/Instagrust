// A device that stopped because it missed a commit, and rejoined, says plainly at that point of the
// thread that messages may be missing between the stop and the rejoin: the message that showed the
// miss is never shown, and nothing else told the person.
//
// Runs on the fake sn-mls module (chat-fakes.ts).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds, servePeer } from './chat-world.ts';
import { WORDS } from './words.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe('a rejoin after a missed commit', { timeout: 60_000 }, () => {
	it('puts one sentence in the thread saying messages may be missing', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.bob.send(id, 'before');
		await w.chat.catchUp(id);
		// The commit is never read by this device, and the place moves past it.
		w.bob.commit(id, (c, g) => c.self_update(g));
		await w.chat.update(id, (r) => (r.lastSeq = w.hub.conv(id).messages.at(-1)!.seq));
		w.bob.send(id, 'the message that shows the miss');
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).warning).not.toBeNull();
		await w.chat.acknowledgeWarning(id);
		servePeer(w, id);
		await w.chat.sync();
		const rec = await w.chat.rec(id);
		expect(rec.rejoin).toBe('none');
		w.bob.send(id, 'after');
		await w.chat.catchUp(id);
		const texts = (await w.chat.readLog(id, 50)).entries.map((e) => e.text);
		expect(texts.filter((t) => t === WORDS.missing)).toHaveLength(1);
		expect(texts.indexOf(WORDS.missing)).toBeLessThan(texts.indexOf('after'));
		expect(texts).not.toContain('the message that shows the miss');
	});

	it('puts nothing in the thread of a first join', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.bob.send(id, 'hello');
		await w.chat.catchUp(id);
		const texts = (await w.chat.readLog(id, 50)).entries.map((e) => e.text);
		expect(texts).not.toContain(WORDS.missing);
	});
});
