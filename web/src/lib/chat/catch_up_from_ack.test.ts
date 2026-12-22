// A device catches up from the point it reached and acked, never from the start: after a restart
// it asks for what came after its ack, handles it in order, and acks the newest (DESIGN 4.10.3).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const fetches = (w: Awaited<ReturnType<typeof chatWorld>>) =>
	w.hub.requests
		.filter((r) => r.method === 'GET' && /\/messages\?/.test(r.path))
		.map((r) => Number(new URLSearchParams(r.path.split('?')[1]).get('after_seq')));

describe('catch up from the ack point', { timeout: 40_000 }, () => {
	it('asks for what came after the ack and acks the newest', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		for (const t of ['one', 'two', 'three']) w.bob.send(id, t);
		await w.chat.sync();
		const acked = w.hub.conv(id).acked.get(w.hub.myDevice)!;
		expect(acked).toBe(w.hub.conv(id).next_seq - 1);
		expect((await w.chat.readLog(id, 10)).entries.map((e) => e.text)).toEqual([
			'one',
			'two',
			'three'
		]);

		// The browser restarts; two more arrive while it is closed.
		await w.chat.close();
		w.bob.send(id, 'four');
		w.bob.send(id, 'five');
		const again = await Chat.open({
			userId: w.user,
			module: w.module,
			store: w.store,
			now: () => w.clock.t
		});
		w.hub.requests.length = 0;
		await again.sync();
		expect(fetches(w)[0]).toBe(acked);
		expect(fetches(w).every((n) => n >= acked)).toBe(true);
		const texts = (await again.readLog(id, 10)).entries.map((e) => e.text);
		expect(texts).toEqual(['one', 'two', 'three', 'four', 'five']);
		expect(w.hub.conv(id).acked.get(w.hub.myDevice)).toBe(w.hub.conv(id).next_seq - 1);
		await again.close();
	});

	it('starts after the commit that added it, and never reads from the start', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		w.bob.send(id, 'first');
		await w.chat.sync();
		expect(Math.min(...fetches(w))).toBe(w.hub.conv(id).messages[0].seq);
		expect((await w.chat.readLog(id, 10)).entries.map((e) => e.text)).toEqual(['first']);
	});

	it('takes each seq once: a repeated page adds nothing to the log', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.bob.send(id, 'once');
		await w.chat.sync();
		await w.chat.update(id, (r) => (r.lastSeq = 0));
		await w.chat.sync();
		const log = (await w.chat.readLog(id, 10)).entries.filter((e) => e.text === 'once');
		expect(log).toHaveLength(1);
	});

	it('sends no read state for a request, and acks once it is accepted', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		w.bob.send(id, 'hi');
		await w.chat.sync();
		expect(w.hub.count('POST', /\/ack$/)).toBe(0);
		await w.chat.accept(id);
		expect(w.hub.count('POST', /\/ack$/)).toBe(1);
	});
});
