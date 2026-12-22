// A send that times out is UNKNOWN, and the retry carries the same client_msg_id and the same
// bytes, so the server answers with the seq it already gave and the log shows the message once
// (DESIGN 4.10.3, ambiguity). A send the server never saw goes the same way.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { chatWorld, closeWorlds } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function accepted() {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	return { w, id };
}

const posts = (w: Awaited<ReturnType<typeof chatWorld>>, id: string) =>
	w.hub.requests.filter((r) => r.method === 'POST' && r.path === `/conversations/${id}/messages`);

describe('send with retry on UNKNOWN', { timeout: 40_000 }, () => {
	it('retries a send whose answer was lost under the same client_msg_id and the same bytes', async () => {
		const { w, id } = await accepted();
		w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 1, mode: 'drop' });
		const first = await w.chat.send(id, 'hello');
		expect(first.state).toBe('unknown');
		const retry = (await w.chat.rec(id)).outbox[0];
		expect(retry.state).toBe('unknown');
		const second = await w.chat.resend(id, retry.id);
		expect(second.state).toBe('sent');
		const [a, b] = posts(w, id).map(
			(r) => r.body as { client_msg_id: string; mls_message: string }
		);
		expect(b.client_msg_id).toBe(a.client_msg_id);
		expect(b.mls_message).toBe(a.mls_message);
		// The server holds one message of Alice's, and the log shows it once, at the seq it gave.
		const mine = w.hub
			.conv(id)
			.messages.filter(
				(m) => m.sender_device_id === w.hub.myDevice && m.content_type === 'application'
			);
		expect(mine).toHaveLength(1);
		const { entries } = await w.chat.readLog(id, 10);
		expect(entries.filter((e) => e.text === 'hello')).toHaveLength(1);
		expect(entries.find((e) => e.text === 'hello')!.seq).toBe(mine[0].seq);
		expect((await w.chat.rec(id)).outbox).toHaveLength(0);
	});

	it('retries a send the server never saw, and the server gets it once', async () => {
		const { w, id } = await accepted();
		w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 1, mode: 'lose' });
		expect((await w.chat.send(id, 'again')).state).toBe('unknown');
		const entry = (await w.chat.rec(id)).outbox[0];
		expect((await w.chat.resend(id, entry.id)).state).toBe('sent');
		const mine = w.hub
			.conv(id)
			.messages.filter(
				(m) => m.sender_device_id === w.hub.myDevice && m.content_type === 'application'
			);
		expect(mine).toHaveLength(1);
	});

	it(
		'retries by itself after a wait, and stops after the third wait',
		{ timeout: 15_000 },
		async () => {
			const w = await chatWorld({ retryMs: [5, 5, 5] });
			const id = w.hub.peerStartsDirect(w.bob);
			await w.chat.sync();
			await w.chat.accept(id);
			w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 9, mode: 'lose' });
			await w.chat.send(id, 'patience');
			await vi.waitFor(() => expect(posts(w, id)).toHaveLength(4), { timeout: 4000, interval: 50 });
			await new Promise((r) => setTimeout(r, 300));
			expect(posts(w, id)).toHaveLength(4);
			expect((await w.chat.rec(id)).outbox[0].state).toBe('unknown');
		}
	);
});
