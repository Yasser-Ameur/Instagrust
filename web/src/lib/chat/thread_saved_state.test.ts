// The thread says the same true sentence in every tab of one profile while a rejoin ask is
// unanswered (DECISIONS Revision 69). What it says comes from the saved
// record, not from which tab asked or which request failed in it: a thread whose read of the
// conversation could not reach the server still draws from the record and the log, and the line
// "could not reach the server" is left to a thread whose saved state says nothing is wrong.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds } from './chat-world.ts';
import { openTab, stubLocks } from './tab-fakes.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

describe('a thread read while the server cannot be reached', { timeout: 120_000 }, () => {
	it('shows the saved state of a rejoin that waits, the same in both tabs', async () => {
		stubLocks();
		const w = await chatWorld({ retryMs: [] });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		const b = await openTab(w);
		w.hub.faults.push({ match: /\/rejoin$/, times: 99, mode: 'status', status: 503 });
		await w.chat.refuse(id, 'refused');
		w.hub.faults.push({ match: /^GET \/conversations\/\d+$/, times: 99, mode: 'lose' });
		const [ta, tb] = await Promise.all([w.chat.thread(id), b.thread(id)]);
		expect(ta.rec.rejoin).not.toBe('none');
		expect(tb.rec).toEqual(ta.rec);
		expect(ta.unreachable).toBe(false);
		expect(tb.unreachable).toBe(false);
	});

	it('shows the stuck group the same in both tabs once the asks have run out', async () => {
		stubLocks();
		const w = await chatWorld({ retryMs: [] });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		const b = await openTab(w);
		w.hub.faults.push({ match: /\/rejoin$/, times: 99, mode: 'status', status: 503 });
		await w.chat.refuse(id, 'refused');
		for (let t = 0; t < 120_000; t += 5_000) {
			w.clock.t += 5_000;
			await Promise.all([w.chat.sync(), b.sync()]);
		}
		w.hub.faults.push({ match: /^GET \/conversations\/\d+$/, times: 99, mode: 'lose' });
		const [ta, tb] = await Promise.all([w.chat.thread(id), b.thread(id)]);
		expect(ta.rec.stuck).toBe(true);
		expect(tb.rec.stuck).toBe(true);
		expect([ta.unreachable, tb.unreachable]).toEqual([false, false]);
	});

	it('still says the server could not be reached when the saved state says nothing is wrong', async () => {
		stubLocks();
		const w = await chatWorld({ retryMs: [] });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.hub.faults.push({ match: /^GET \/conversations\/\d+$/, times: 99, mode: 'lose' });
		const t = await w.chat.thread(id);
		expect(t.rec.rejoin).toBe('none');
		expect(t.unreachable).toBe(true);
	});
});

describe('a thread of a conversation the server no longer lists for this user', () => {
	it('tells a device that had joined that it is no longer in it', async () => {
		const w = await chatWorld({ retryMs: [] });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.bob.send(id, 'from before');
		await w.chat.catchUp(id);
		// The user was removed while this device was away: the server answers 404, as for a
		// conversation that was never there, and the device never read the commit that removed it.
		w.hub.conv(id).members.set(w.hub.me, 'removed');
		const t = await w.chat.thread(id);
		expect(t.view).toBeNull();
		expect(t.offline).toBe(false);
		expect(t.formerMember).toBe(true);
		expect(t.entries.map((e) => e.text)).toEqual(['from before']);
	});

	it('does not say it of a conversation this device never joined', async () => {
		const w = await chatWorld({ retryMs: [] });
		const t = await w.chat.thread('5999');
		expect(t.view).toBeNull();
		expect(t.formerMember).toBe(false);
	});
});

describe('a change one tab saves', () => {
	it('is told to the other tabs of the profile, so each redraws from the saved record', async () => {
		stubLocks();
		const w = await chatWorld({ retryMs: [] });
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		const b = await openTab(w);
		const told: (string | null)[] = [];
		b.onChange((changed) => told.push(changed));
		w.hub.faults.push({ match: /\/rejoin$/, times: 99, mode: 'status', status: 503 });
		await w.chat.refuse(id, 'refused');
		await vi.waitFor(() => expect(told).toContain(id), { timeout: 2_000 });
		expect((await b.rec(id)).rejoin).not.toBe('none');
	});
});
