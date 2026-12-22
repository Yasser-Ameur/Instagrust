// The WebSocket of the chat (DESIGN 4.5.1): a latency path and nothing more. Every frame leads to
// the same REST operations a resync does, so a dropped frame, a missed socket or a reconnect
// loses nothing: `ready` and `resync` run the whole sync, `msg` and `fetch` read from the ack
// point, `welcome`, `pending_add` and `pending_removal` run their own steps.
//
// What a close means follows the table of DESIGN 4.5.1: a close the server meant to end the
// connection (4002 to 4005, and the client's own mistakes 1002, 1003, 1008, 1009) never loops;
// the others reconnect with exponential backoff and jitter.

import type { Envelope } from '#lib/api/types.ts';
import type { Chat } from './conversations.ts';

export type Frame = { t: string } & Record<string, unknown>;

export type WebSocketLike = {
	send(data: string): void;
	close(code?: number, reason?: string): void;
	onopen: ((e: unknown) => void) | null;
	onmessage: ((e: { data: unknown }) => void) | null;
	onclose: ((e: { code: number }) => void) | null;
	onerror: ((e: unknown) => void) | null;
};

export type EndReason = 'signed_out' | 'device' | 'superseded' | 'pending_deletion' | 'client_bug';

export type SocketOptions = {
	deviceId: string;
	url: string;
	open?: (url: string, protocol: string) => WebSocketLike;
	onFrame: (frame: Frame) => void;
	onEnd?: (reason: EndReason) => void;
	// Reads GET /me after two refused upgrades: 'signed_out', 'pending_deletion' or 'ok'.
	checkSession?: () => Promise<'signed_out' | 'pending_deletion' | 'ok'>;
	random?: () => number;
	setTimer?: (fn: () => void, ms: number) => unknown;
	clearTimer?: (t: unknown) => void;
};

const NO_LOOP: Record<number, EndReason> = {
	4002: 'signed_out',
	4003: 'device',
	4004: 'superseded',
	4005: 'pending_deletion',
	1002: 'client_bug',
	1003: 'client_bug',
	1008: 'client_bug',
	1009: 'client_bug'
};

export const BACKOFF_MS = { first: 1_000, max: 30_000 };

export class ChatSocket {
	private ws: WebSocketLike | null = null;
	private stopped = false;
	private ended: EndReason | null = null;
	private timer: unknown = null;
	private step = 0;
	// Consecutive closes with no open between them.
	private refused = 0;
	private opened = false;
	private readonly setTimer: (fn: () => void, ms: number) => unknown;
	private readonly clearTimer: (t: unknown) => void;

	constructor(private readonly o: SocketOptions) {
		this.setTimer = o.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
		this.clearTimer = o.clearTimer ?? ((t) => clearTimeout(t as ReturnType<typeof setTimeout>));
	}

	get endedBy(): EndReason | null {
		return this.ended;
	}

	start(): void {
		if (this.stopped || this.ws) return;
		this.connect();
	}

	// After a close that said "do not reconnect by yourself" (4004), the reader acts: this runs
	// again when the tab becomes visible.
	resume(): void {
		if (this.stopped || this.ws || this.ended !== 'superseded') return;
		this.ended = null;
		this.connect();
	}

	stop(): void {
		this.stopped = true;
		if (this.timer !== null) this.clearTimer(this.timer);
		this.timer = null;
		const ws = this.ws;
		this.ws = null;
		if (ws) {
			ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null;
			try {
				ws.close(1000, 'done');
			} catch {
				// Already closed.
			}
		}
	}

	private connect(): void {
		this.opened = false;
		const open =
			this.o.open ?? ((url, protocol) => new WebSocket(url, protocol) as unknown as WebSocketLike);
		let ws: WebSocketLike;
		try {
			ws = open(this.o.url, 'sn.v1');
		} catch {
			this.later();
			return;
		}
		this.ws = ws;
		ws.onopen = () => {
			this.opened = true;
			this.refused = 0;
			ws.send(JSON.stringify({ t: 'hello', device_id: this.o.deviceId }));
		};
		ws.onmessage = (e) => {
			let frame: Frame;
			try {
				if (typeof e.data !== 'string') return;
				frame = JSON.parse(e.data) as Frame;
			} catch {
				return;
			}
			if (typeof frame?.t !== 'string') return;
			if (frame.t === 'ping') {
				ws.send(JSON.stringify({ t: 'pong' }));
				return;
			}
			if (frame.t === 'ready') this.step = 0;
			this.o.onFrame(frame);
		};
		ws.onerror = () => {};
		ws.onclose = (e) => {
			if (this.ws !== ws) return;
			this.ws = null;
			if (this.stopped) return;
			const end = NO_LOOP[e.code];
			if (end) {
				this.ended = end;
				this.o.onEnd?.(end);
				return;
			}
			if (!this.opened) this.refused += 1;
			void this.reconnect();
		};
	}

	private async reconnect(): Promise<void> {
		// A browser reports every refused upgrade as 1006: after two with no open between them the
		// session is read once, since a sign out or a deletion looks the same from here.
		if (this.refused >= 2 && this.o.checkSession) {
			try {
				const s = await this.o.checkSession();
				if (this.stopped) return;
				if (s === 'signed_out' || s === 'pending_deletion') {
					this.ended = s;
					this.o.onEnd?.(s);
					return;
				}
			} catch {
				// No answer: keep backing off.
			}
		}
		this.later();
	}

	private later(): void {
		if (this.stopped) return;
		const base = Math.min(BACKOFF_MS.max, BACKOFF_MS.first * 2 ** this.step);
		this.step += 1;
		const jitter = 0.5 + (this.o.random ?? Math.random)();
		this.timer = this.setTimer(
			() => {
				this.timer = null;
				if (!this.stopped) this.connect();
			},
			Math.round(base * jitter)
		);
	}
}

// Connects a chat to a socket: each frame runs the REST operation it stands for. A failure of one
// is left to the next resync.
export function attachSocket(
	chat: Chat,
	options: Omit<SocketOptions, 'deviceId' | 'onFrame'> & { onSettled?: () => void }
): ChatSocket {
	const quiet = (p: Promise<unknown>) =>
		void p.catch(() => {}).finally(() => options.onSettled?.());
	const socket = new ChatSocket({
		...options,
		deviceId: chat.deviceId,
		onFrame(frame) {
			switch (frame.t) {
				case 'ready':
				case 'resync':
					quiet(chat.sync());
					break;
				case 'msg':
					quiet(chat.push(frame.envelope as Envelope));
					break;
				case 'fetch':
					quiet(chat.catchUp(String(frame.conversation_id)));
					break;
				case 'welcome':
					quiet(chat.joinWelcomes());
					break;
				case 'pending_add':
					quiet(chat.pendingAdds());
					break;
				case 'pending_removal':
					quiet(chat.removals(String(frame.conversation_id), (frame.device_ids as string[]) ?? []));
					break;
				case 'conversation':
					// A new group id shows in the view: the sync forgets the old group.
					quiet(chat.sync());
					break;
				case 'member_left':
					chat.changed(null);
					break;
				default:
					// presence and typing are not used.
					break;
			}
		}
	});
	chat.onClose(() => socket.stop());
	return socket;
}

export function socketUrl(loc: { protocol: string; host: string }): string {
	return `${loc.protocol === 'https:' ? 'wss:' : 'ws:'}//${loc.host}/api/v1/ws`;
}
