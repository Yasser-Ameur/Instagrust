// The chat socket: hello first, pong for ping, a reconnect with backoff and jitter for the closes
// that allow one, no loop for the ones that forbid it (DESIGN 4.5.1), and each frame leading to the
// REST step it stands for.
import { describe, expect, it, vi } from 'vitest';
import { ChatSocket, attachSocket, socketUrl, type WebSocketLike } from './socket.ts';
import type { Chat } from './conversations.ts';

class FakeWs implements WebSocketLike {
	sent: string[] = [];
	closedWith: number | null = null;
	onopen: ((e: unknown) => void) | null = null;
	onmessage: ((e: { data: unknown }) => void) | null = null;
	onclose: ((e: { code: number }) => void) | null = null;
	onerror: ((e: unknown) => void) | null = null;
	send(d: string) {
		this.sent.push(d);
	}
	close(code?: number) {
		this.closedWith = code ?? 1000;
	}
	open() {
		this.onopen?.({});
	}
	say(frame: unknown) {
		this.onmessage?.({ data: typeof frame === 'string' ? frame : JSON.stringify(frame) });
	}
	drop(code: number) {
		this.onclose?.({ code });
	}
}

function rig(extra: Partial<ConstructorParameters<typeof ChatSocket>[0]> = {}) {
	const sockets: FakeWs[] = [];
	const frames: unknown[] = [];
	const ends: string[] = [];
	const timers: { fn: () => void; ms: number }[] = [];
	const socket = new ChatSocket({
		deviceId: '42',
		url: 'ws://h/api/v1/ws',
		open: () => {
			const w = new FakeWs();
			sockets.push(w);
			return w;
		},
		onFrame: (f) => frames.push(f),
		onEnd: (r) => ends.push(r),
		random: () => 0.5,
		setTimer: (fn, ms) => (timers.push({ fn, ms }), timers.length),
		clearTimer: () => {},
		...extra
	});
	return { socket, sockets, frames, ends, timers };
}

describe('the chat socket', () => {
	it('sends hello with the device id first, answers a ping, and passes the other frames on', () => {
		const r = rig();
		r.socket.start();
		r.sockets[0].open();
		expect(JSON.parse(r.sockets[0].sent[0])).toEqual({ t: 'hello', device_id: '42' });
		r.sockets[0].say({ t: 'ping' });
		expect(JSON.parse(r.sockets[0].sent[1])).toEqual({ t: 'pong' });
		r.sockets[0].say({ t: 'ready', server_time: 'x' });
		r.sockets[0].say('not json');
		r.sockets[0].say({ nope: 1 });
		expect(r.frames).toEqual([{ t: 'ready', server_time: 'x' }]);
	});

	it('reconnects with a doubling wait and jitter after 1006, 1001, 1011, 1013, 4000 and 4001', () => {
		const r = rig();
		r.socket.start();
		for (const [i, code] of [1006, 1001, 1011].entries()) {
			r.sockets[i].open();
			r.sockets[i].drop(code);
			r.timers.at(-1)!.fn();
		}
		expect(r.timers.map((t) => t.ms)).toEqual([1000, 2000, 4000]);
		for (const code of [1013, 4000, 4001]) {
			const w = r.sockets.at(-1)!;
			w.open();
			w.say({ t: 'ready', server_time: 'x' });
			w.drop(code);
			expect(r.timers.at(-1)!.ms).toBe(1000);
			r.timers.at(-1)!.fn();
		}
		expect(r.ends).toEqual([]);
	});

	it('does not loop on the closes that forbid it, and says why', () => {
		for (const [code, why] of [
			[4002, 'signed_out'],
			[4003, 'device'],
			[4004, 'superseded'],
			[4005, 'pending_deletion'],
			[1003, 'client_bug'],
			[1009, 'client_bug'],
			[1008, 'client_bug'],
			[1002, 'client_bug']
		] as const) {
			const r = rig();
			r.socket.start();
			r.sockets[0].open();
			r.sockets[0].drop(code);
			expect(r.ends).toEqual([why]);
			expect(r.timers).toHaveLength(0);
			expect(r.sockets).toHaveLength(1);
		}
	});

	it('reconnects after 4004 only when the reader acts', () => {
		const r = rig();
		r.socket.start();
		r.sockets[0].open();
		r.sockets[0].drop(4004);
		r.socket.resume();
		expect(r.sockets).toHaveLength(2);
	});

	it('reads the session once after two refused upgrades, and stops for a signed out user', async () => {
		const check = vi.fn(async () => 'signed_out' as const);
		const r = rig({ checkSession: check });
		r.socket.start();
		r.sockets[0].drop(1006);
		expect(check).not.toHaveBeenCalled();
		r.timers.at(-1)!.fn();
		r.sockets[1].drop(1006);
		await vi.waitFor(() => expect(r.ends).toEqual(['signed_out']));
		expect(check).toHaveBeenCalledTimes(1);
		expect(r.timers).toHaveLength(1);
	});

	it('stop closes the socket and never reconnects', () => {
		const r = rig();
		r.socket.start();
		r.sockets[0].open();
		r.socket.stop();
		expect(r.sockets[0].closedWith).toBe(1000);
		r.sockets[0].drop(1006);
		expect(r.timers).toHaveLength(0);
	});

	it('builds the address from the page address', () => {
		expect(socketUrl({ protocol: 'https:', host: 'a.example' })).toBe('wss://a.example/api/v1/ws');
		expect(socketUrl({ protocol: 'http:', host: 'localhost:5173' })).toBe(
			'ws://localhost:5173/api/v1/ws'
		);
	});
});

describe('frames lead to REST steps', () => {
	it('maps each frame to its operation', async () => {
		const calls: string[] = [];
		const op =
			(name: string) =>
			(...a: unknown[]) => (calls.push(`${name} ${a.join(',')}`), Promise.resolve());
		const chat = {
			deviceId: '42',
			sync: op('sync'),
			push: (e: { seq: number }) => (calls.push(`push ${e.seq}`), Promise.resolve()),
			catchUp: op('catchUp'),
			joinWelcomes: op('joinWelcomes'),
			pendingAdds: op('pendingAdds'),
			removals: (id: string, ids: string[]) => (
				calls.push(`removals ${id} ${ids}`),
				Promise.resolve(true)
			),
			changed: (id: string | null) => calls.push(`changed ${id}`),
			onClose: () => {}
		} as unknown as Chat;
		const sockets: FakeWs[] = [];
		attachSocket(chat, {
			url: 'ws://x',
			open: () => (sockets.push(new FakeWs()), sockets[0])
		}).start();
		const w = sockets[0];
		w.open();
		for (const f of [
			{ t: 'ready', server_time: 'x' },
			{ t: 'resync' },
			{ t: 'msg', envelope: { seq: 7, conversation_id: '5' } },
			{ t: 'fetch', conversation_id: '5', seq: 9 },
			{ t: 'welcome', welcome: { id: '1' } },
			{ t: 'pending_add', conversation_id: '5', device_id: '9', user_id: '2', readd: false },
			{ t: 'pending_removal', conversation_id: '5', device_ids: ['9', '10'] },
			{ t: 'conversation', conversation: {} },
			{ t: 'typing', conversation_id: '5', user_id: '2' }
		])
			w.say(f);
		expect(calls).toEqual([
			'sync ',
			'sync ',
			'push 7',
			'catchUp 5',
			'joinWelcomes ',
			'pendingAdds ',
			'removals 5 9,10',
			'sync '
		]);
	});
});
