// What the device does with each kind of module error on an envelope (DECISIONS Revision 57): codec and untrusted refuse at once and ask once; input is fetched again exactly three
// times; anything else on an application message leaves it unreadable and the chat goes on.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, chatWorld, closeWorlds, intercept, type Call } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const rejoins = (w: { hub: { count: (m: string, p: RegExp) => number } }) =>
	w.hub.count('POST', /\/rejoin$/);

// A member whose next envelope is `type` with this message, and a count of process calls.
async function withEnvelope(
	type: 'commit' | 'application',
	message: string,
	fail?: string
): Promise<{ w: Awaited<ReturnType<typeof chatWorld>>; id: string; processed: Call[] }> {
	const processed: Call[] = [];
	let armed = false;
	const w = await chatWorld({
		wrapModule: intercept((c) => {
			if (c.name === 'process' && armed) {
				processed.push(c);
				return fail;
			}
		})
	});
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	const conv = w.hub.conv(id);
	conv.messages.push({
		conversation_id: id,
		seq: conv.next_seq,
		sender_device_id: w.bob.deviceId,
		content_type: type,
		epoch: conv.epoch,
		mls_message: message,
		declared: type === 'commit' ? { adds: [], removes: [] } : null,
		created_at: new Date().toISOString()
	});
	conv.next_seq += 1;
	armed = true;
	await w.chat.catchUp(id);
	return { w, id, processed };
}

const garbage = Buffer.from('not an mls message at all').toString('base64');

describe('codec and input', { timeout: 60_000 }, () => {
	it('codec on a commit refuses at once, warns and asks once, with no second call', async () => {
		const { w, id, processed } = await withEnvelope('commit', garbage);
		expect(processed).toHaveLength(1);
		const rec = await w.chat.rec(id);
		expect(rec.warning).toMatchObject({ kind: 'refused', acked: false });
		expect(rejoins(w)).toBe(1);
	});

	it('codec on an application message refuses at once, warns and asks once', async () => {
		const { w, id, processed } = await withEnvelope('application', garbage);
		expect(processed).toHaveLength(1);
		expect((await w.chat.rec(id)).warning).toMatchObject({ kind: 'refused' });
		expect(rejoins(w)).toBe(1);
	});

	it('input on a commit is tried exactly four times, the first and three fetches again', async () => {
		const { w, id, processed } = await withEnvelope('commit', '!!not base64!!');
		expect(processed).toHaveLength(4);
		expect((await w.chat.rec(id)).warning?.kind).toBe('refused');
		expect(rejoins(w)).toBe(1);
	});

	it('input on an application message is tried exactly four times, then shown unreadable', async () => {
		const { w, id, processed } = await withEnvelope('application', '!!not base64!!');
		expect(processed).toHaveLength(4);
		const rec = await w.chat.rec(id);
		expect(rec.warning).toBeNull();
		expect(rejoins(w)).toBe(0);
		expect((await w.chat.readLog(id, 5)).entries.map((e) => e.kind)).toEqual(['unreadable']);
	});

	it('untrusted on an application message warns and asks; any other kind leaves it unreadable', async () => {
		const bad = await withEnvelope('application', garbage, 'untrusted: a sender not in the group');
		expect((await bad.w.chat.rec(bad.id)).warning?.kind).toBe('refused');
		expect(rejoins(bad.w)).toBe(1);
		await closeWorlds();
		const odd = await withEnvelope('application', garbage, 'weird: something else');
		expect((await odd.w.chat.rec(odd.id)).warning).toBeNull();
		expect(rejoins(odd.w)).toBe(0);
		expect((await odd.w.chat.readLog(odd.id, 5)).entries.map((e) => e.kind)).toEqual([
			'unreadable'
		]);
		void BOB;
	});
});
