// The ask is counted before the POST: a rejoin that answers 500, or never answers, still counts,
// so a failing server is asked 3 times at most (DECISIONS Revision 57).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function member() {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	return { w, id };
}

describe('the ask is counted before the POST', { timeout: 60_000 }, () => {
	it('a rejoin that answers 500 stops at 3 asks over ten minutes', async () => {
		const { w, id } = await member();
		w.hub.faults.push({
			match: /POST \/conversations\/\d+\/rejoin$/,
			times: 999,
			mode: 'status',
			status: 500
		});
		await w.chat.refuse(id, 'refused');
		for (let t = 0; t < 600_000; t += 15_000) {
			w.clock.t += 15_000;
			await w.chat.sync();
		}
		expect(w.hub.count('POST', /\/rejoin$/)).toBe(3);
		expect(await w.chat.rec(id)).toMatchObject({ asks: 3, stuck: true });
	});

	it('a rejoin that never answers is already counted while it waits', async () => {
		const { w, id } = await member();
		const inner = globalThis.fetch;
		vi.stubGlobal('fetch', (url: string, init?: RequestInit) =>
			/\/rejoin$/.test(url)
				? new Promise<Response>((_, reject) =>
						init?.signal?.addEventListener('abort', () => reject(new Error('aborted')))
					)
				: inner(url, init)
		);
		const ask = w.chat.refuse(id, 'refused').catch(() => {});
		await vi.waitFor(async () => expect((await w.chat.rec(id)).asks).toBe(1));
		await w.chat.close();
		await ask;
	});
});
