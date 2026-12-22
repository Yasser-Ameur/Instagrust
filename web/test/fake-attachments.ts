// A faked media side of the server for the attachment tests: POST /uploads, PUT and HEAD of an
// upload, its discard, its completion, POST /attachments and the media host's GET /m/<blob>. Every request is
// recorded with its method, URL and body bytes, so a test can look for what must never be there.
// It wraps the fetch that is current when `install` runs, so the chat hub's fake keeps the chat
// routes. Call `vi.unstubAllGlobals()` after each test.
import { createHash } from 'node:crypto';
import { vi } from 'vitest';

export type Seen = { method: string; url: string; body: Uint8Array | null; headers: Headers };

const json = (status: number, body?: unknown, headers: Record<string, string> = {}) =>
	new Response(body === undefined ? null : JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json', ...headers }
	});

export class FakeAttachments {
	seen: Seen[] = [];
	// The blobs the media host holds, by name.
	blobs = new Map<string, Uint8Array>();
	registered: string[] = [];
	// The ids of the uploads the client discarded with DELETE /uploads/{id}.
	discarded: string[] = [];
	// Answer the POST /attachments with this status instead of registering.
	failRegister: number | null = null;
	// A name to answer 404 for, as a blob the server already deleted.
	gone = new Set<string>();
	// Fail the next `n` chunk PUTs with this status.
	failPut: { times: number; status: number } | null = null;
	failCreate: { status: number; code: string; extra?: Record<string, unknown> } | null = null;
	private uploads = new Map<string, { size: number; type: string; bytes: Uint8Array[] }>();
	private next = 1;

	install(): void {
		const prior = globalThis.fetch;
		vi.stubGlobal('fetch', async (input: string | URL | Request, init?: RequestInit) => {
			const url = String(input);
			const method = init?.method ?? 'GET';
			const mine =
				/^\/api\/v1\/(uploads|attachments)/.test(url) || /^(https?:\/\/[^/]+)?\/m\//.test(url);
			if (!mine) return prior(input as string, init);
			let body: Uint8Array | null = null;
			if (init?.body !== undefined && init.body !== null)
				body = new Uint8Array(await new Response(init.body as BodyInit).arrayBuffer());
			this.seen.push({ method, url, body, headers: new Headers(init?.headers) });
			return this.route(method, url, body, new Headers(init?.headers));
		});
	}

	private route(method: string, url: string, body: Uint8Array | null, h: Headers): Response {
		let m: RegExpMatchArray | null;
		if (method === 'POST' && url === '/api/v1/uploads') {
			if (this.failCreate)
				return json(this.failCreate.status, {
					error: { code: this.failCreate.code, message: 'x', extra: this.failCreate.extra }
				});
			const o = JSON.parse(new TextDecoder().decode(body!)) as {
				byte_size: number;
				content_type: string;
			};
			const id = String(this.next++);
			this.uploads.set(id, { size: o.byte_size, type: o.content_type, bytes: [] });
			return json(201, { upload_id: id, max_bytes: 104_857_600 });
		}
		if ((m = url.match(/^\/api\/v1\/uploads\/(\d+)$/))) {
			const up = this.uploads.get(m[1]);
			if (!up) return json(404, { error: { code: 'not_found', message: 'x' } });
			const held = up.bytes.reduce((n, b) => n + b.length, 0);
			if (method === 'DELETE') {
				this.uploads.delete(m[1]);
				this.discarded.push(m[1]);
				return new Response(null, { status: 204 });
			}
			if (method === 'HEAD')
				return new Response(null, { status: 204, headers: { 'Upload-Offset': String(held) } });
			if (method === 'PUT') {
				if (this.failPut && this.failPut.times > 0) {
					this.failPut.times -= 1;
					return json(this.failPut.status, { error: { code: 'unavailable', message: 'x' } });
				}
				if (Number(h.get('Upload-Offset')) !== held)
					return json(409, {
						error: { code: 'offset_mismatch', message: 'x', extra: { offset: held } }
					});
				up.bytes.push(body!);
				return new Response(null, {
					status: 204,
					headers: { 'Upload-Offset': String(held + body!.length) }
				});
			}
		}
		if (method === 'POST' && (m = url.match(/^\/api\/v1\/uploads\/(\d+)\/complete$/))) {
			const up = this.uploads.get(m[1])!;
			const all = Buffer.concat(up.bytes);
			const name = `${createHash('sha256').update(all).digest('hex')}.bin`;
			this.blobs.set(name, new Uint8Array(all));
			return json(201, { blob: name, byte_size: all.length });
		}
		if (method === 'POST' && url === '/api/v1/attachments') {
			const o = JSON.parse(new TextDecoder().decode(body!)) as { blob: string };
			if (this.failRegister !== null)
				return json(this.failRegister, { error: { code: 'unavailable', message: 'x' } });
			if (!this.blobs.has(o.blob)) return json(404, { error: { code: 'not_found', message: 'x' } });
			this.registered.push(o.blob);
			return new Response(null, { status: 204 });
		}
		if (
			method === 'GET' &&
			(m = url.match(/\/m\/([0-9a-f]{2})\/([0-9a-f]{2})\/(\1\2[0-9a-f]{60}\.bin)$/))
		) {
			const bytes = this.blobs.get(m[3]);
			if (!bytes || this.gone.has(m[3])) return new Response('gone', { status: 404 });
			return new Response(bytes.slice(), { status: 200 });
		}
		return json(404, { error: { code: 'not_found', message: 'x' } });
	}

	// Every byte string a request carried: URL, headers' values and body, as latin1 text.
	wire(): string[] {
		return this.seen.flatMap((s) => [
			s.url,
			...[...s.headers.values()],
			s.body ? Buffer.from(s.body).toString('latin1') : ''
		]);
	}
}

export const hexOf = (bytes: Uint8Array): string =>
	createHash('sha256').update(bytes).digest('hex');
