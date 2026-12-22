// The server's exact shapes, as literals: the Welcome frame carries no group fields and
// only wakes the device, a pending_removal frame, the 409 removal_pending body, the key package
// claim answer, the pending add claim answer and the conversation frame of a group restart.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { attachSocket, type WebSocketLike } from './socket.ts';
import { BOB, CARA, chatWorld, closeWorlds, type World } from './chat-world.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

class Ws implements WebSocketLike {
	onopen: ((e: unknown) => void) | null = null;
	onmessage: ((e: { data: unknown }) => void) | null = null;
	onclose: ((e: { code: number }) => void) | null = null;
	onerror: ((e: unknown) => void) | null = null;
	send() {}
	close() {}
}

// Says one frame over a socket attached to the chat and waits for the step it started.
async function say(w: World, frame: Record<string, unknown>): Promise<void> {
	const ws = new Ws();
	let settled!: () => void;
	const done = new Promise<void>((resolve) => (settled = resolve));
	const socket = attachSocket(w.chat, {
		url: 'ws://h/api/v1/ws',
		open: () => ws,
		random: () => 0.5,
		setTimer: () => 0,
		clearTimer: () => {},
		onSettled: settled
	});
	socket.start();
	ws.onopen?.({});
	ws.onmessage?.({ data: JSON.stringify(frame) });
	await done;
	socket.stop();
}

async function withSecondDevice() {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	w.hub.certifyPeerDevice(w.bob, '9200000000000001');
	await w.chat.pendingAdds();
	return { w, id };
}

describe('the server frames and bodies, as written', { timeout: 60_000 }, () => {
	it('a welcome frame has no group fields: it only wakes the device, which reads the row from the list', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		const row = w.hub.welcomes[0];
		w.hub.requests.length = 0;
		await say(w, {
			t: 'welcome',
			welcome: {
				commit_seq: row.commit_seq,
				conversation_id: id,
				id: 'frame-id-is-not-the-row-id',
				welcome: Buffer.from('this is not a welcome').toString('base64')
			}
		});
		const listed = w.hub.requests.filter((r) => r.method === 'GET' && /\/welcomes$/.test(r.path));
		expect(listed).toHaveLength(1);
		const rec = await w.chat.rec(id);
		expect(rec.groupId).toBe(w.hub.conv(id).group_id);
		expect(rec).toMatchObject({ rejoin: 'none', refusedRows: [], warning: null });
		expect(w.hub.requests.some((r) => /welcomes\/frame-id/.test(r.path))).toBe(false);
	});

	it('a pending_removal frame commits the removal it names', async () => {
		const { w, id } = await withSecondDevice();
		w.hub.revokeDevice('9200000000000001');
		await say(w, {
			t: 'pending_removal',
			conversation_id: id,
			device_ids: ['9200000000000001']
		});
		expect(w.hub.conv(id).removals).toEqual([]);
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).not.toContain('9200000000000001');
	});

	it('a 409 removal_pending with the ids in extra commits them and sends again under the same id', async () => {
		const { w, id } = await withSecondDevice();
		w.hub.revokeDevice('9200000000000001');
		const inner = globalThis.fetch;
		let answered = false;
		vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
			if (!answered && init?.method === 'POST' && /\/messages$/.test(url)) {
				answered = true;
				return new Response(
					JSON.stringify({
						error: {
							code: 'removal_pending',
							extra: { pending_removals: ['9200000000000001'] },
							message: 'Devices must be removed first.'
						}
					}),
					{ status: 409, headers: { 'Content-Type': 'application/json' } }
				);
			}
			return inner(url, init);
		});
		const out = await w.chat.send(id, 'after the 409');
		expect(out.state).toBe('sent');
		expect(w.hub.conv(id).removals).toEqual([]);
		const bodies = w.hub.requests
			.filter((r) => r.method === 'POST' && r.path === `/conversations/${id}/messages`)
			.map((r) => r.body as Record<string, unknown>);
		expect(
			bodies.some(
				(b) => JSON.stringify(b.declared) === '{"adds":[],"removes":["9200000000000001"]}'
			)
		).toBe(true);
	});

	it('a key package claim answers {directory, packages: [{device_id, key_package}]}', async () => {
		const w = await chatWorld();
		const inner = globalThis.fetch;
		let seen: unknown = null;
		vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
			const r = await inner(url, init);
			if (url.includes(`/users/${BOB}/key-packages/claim`)) seen = await r.clone().json();
			return r;
		});
		const { id } = await w.chat.start([BOB], { [BOB]: 'Bob' });
		expect(id).toBeTruthy();
		expect(Object.keys(seen as object).sort()).toEqual(['directory', 'packages']);
		const packages = (seen as { packages: Record<string, unknown>[] }).packages;
		expect(packages.length).toBeGreaterThan(0);
		for (const p of packages) expect(Object.keys(p).sort()).toEqual(['device_id', 'key_package']);
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).toContain(w.bob.deviceId);
	});

	it('a pending add claim answers {directory, key_package, readd} and readd picks the re-add', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		const inner = globalThis.fetch;
		let seen: unknown = null;
		vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
			const r = await inner(url, init);
			if (/pending-adds\/\d+\/claim$/.test(url)) seen = await r.clone().json();
			return r;
		});
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		await w.chat.pendingAdds();
		expect(Object.keys(seen as object).sort()).toEqual(['directory', 'key_package', 'readd']);
		expect((seen as { readd: boolean }).readd).toBe(false);
		expect(w.hub.conv(id).devices.map((d) => d.device_id)).toContain('9200000000000001');
	});

	it('a conversation frame after a group restart makes the device forget the old group and wait', async () => {
		const w = await chatWorld();
		w.hub.addPeer(CARA, 'Cara');
		const { id } = await w.chat.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' });
		const old = (await w.chat.rec(id)).groupId;
		expect(old).toBeTruthy();
		const conv = w.hub.conv(id);
		const group = Buffer.from('the restarted group').toString('base64');
		conv.group_id = group;
		conv.epoch = 0;
		w.hub.requests.length = 0;
		await say(w, {
			t: 'conversation',
			conversation: { id, group_id: group, epoch: 0, last_seq: conv.next_seq - 1, members: [] }
		});
		const rec = await w.chat.rec(id);
		expect(rec.groupId).toBeNull();
		expect(rec.rejoin).toBe('none');
		expect(w.hub.count('POST', /\/rejoin$/)).toBe(0);
	});
});
