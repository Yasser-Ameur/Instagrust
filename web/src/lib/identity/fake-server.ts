// A faked fetch for the identity routes of DESIGN 4.2.12, for tests: GET /me, GET
// /me/identity/escrow, GET /me/devices, GET /me/sessions and the two changes. By default it
// keeps an identity (key and seq) and the signed-in user, and the changes act on them with the
// server's own checks: a rotation lands at seq + 1 only, a reset only at its expected_seq and for
// the signed-in user (DECISIONS Revision 46). A test may set any answer instead. Every request is
// recorded with its URL and parsed body.
import { vi } from 'vitest';

export type Recorded = { method: string; url: string; body: unknown };

export type Answer = { status: number; body?: unknown; headers?: Record<string, string> };

// A function may answer later, to hold a request while a test runs another tab.
type Route = Answer | ((body: never) => Answer | Promise<Answer>) | Error;

export class FakeServer {
	requests: Recorded[] = [];
	key: string;
	seq: number;
	user: string;
	me: Route | null = null;
	escrow: Route | null = null;
	devices: Answer = { status: 200, body: [] };
	// The device list after a rotation lands, when a test sets one.
	devicesAfter: Answer | null = null;
	sessions: Answer = { status: 200, body: [] };
	rotate: Route = (body: RotateBody) => this.land(body);
	reset: Route = (body: ResetBody) => this.landReset(body);

	constructor(identityKey: string, seq: number, user = '7310000000000001') {
		this.key = identityKey;
		this.seq = seq;
		this.user = user;
	}

	// The escrow answer, naming the session's user as the server does.
	identity(identityKey: string, seq: number, user = this.user): Answer {
		return {
			status: 200,
			body: { user_id: user, identity_key: identityKey, seq, escrow: 'AA==', escrow_salt: 'AA==' }
		};
	}

	// A rotation as the server checks it: seq + 1, and a key the identity has not held.
	land(body: RotateBody): Answer {
		if (body.new_seq !== this.seq + 1) return refusal(409, 'conflict', { identity_seq: this.seq });
		if (body.new_identity.identity_key === this.key) return refusal(422, 'validation_failed');
		this.key = body.new_identity.identity_key;
		this.seq += 1;
		if (this.devicesAfter) this.devices = this.devicesAfter;
		return { status: 204 };
	}

	landReset(body: ResetBody): Answer {
		if (body.user_id !== this.user) return refusal(404, 'not_found');
		if (body.expected_seq !== this.seq) return refusal(409, 'conflict', { identity_seq: this.seq });
		if (body.new_identity.identity_key === this.key) return refusal(422, 'validation_failed');
		this.key = body.new_identity.identity_key;
		this.seq += 1;
		return { status: 204 };
	}

	install(): void {
		vi.stubGlobal('fetch', (input: string, init?: RequestInit) => this.handle(input, init));
	}

	private async handle(url: string, init?: RequestInit): Promise<Response> {
		const method = init?.method ?? 'GET';
		const body = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
		this.requests.push({ method, url, body });
		const path = url.replace(/^\/api\/v1/, '');
		let answer: Route;
		if (method === 'GET' && path === '/me')
			answer = this.me ?? { status: 200, body: { user: { id: this.user } } };
		else if (method === 'GET' && path === '/me/identity/escrow')
			answer = this.escrow ?? this.identity(this.key, this.seq);
		else if (method === 'GET' && path === '/me/devices') answer = this.devices;
		else if (method === 'GET' && path === '/me/sessions') answer = this.sessions;
		else if (method === 'POST' && path === '/me/identity/rotate') answer = this.rotate;
		else if (method === 'POST' && path === '/me/identity/reset') answer = this.reset;
		else answer = { status: 404, body: { error: { code: 'not_found', message: 'no route' } } };
		if (answer instanceof Error) throw answer;
		const a = typeof answer === 'function' ? await answer(body as never) : answer;
		return new Response(a.status === 204 || a.body === undefined ? null : JSON.stringify(a.body), {
			status: a.status,
			headers: { 'Content-Type': 'application/json', ...a.headers }
		});
	}

	posts(path: string): Recorded[] {
		return this.requests.filter((r) => r.method === 'POST' && r.url === '/api/v1' + path);
	}
}

type RotateBody = { new_identity: { identity_key: string }; new_seq: number };
type ResetBody = { new_identity: { identity_key: string }; expected_seq: number; user_id: string };

export function refusal(status: number, code: string, extra?: unknown): Answer {
	return { status, body: { error: { code, message: 'server words', extra } } };
}
