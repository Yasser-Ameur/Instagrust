// The send flow end to end against the faked server, on the real sn-mls stream: an image and a
// file go out sealed, nothing readable is in any request, a failed upload leaves no message, and
// an attachment a contact sends is read, shown as an attachment and opens.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakeAttachments } from '../../../test/fake-attachments.ts';
import { realStream, streamBuilt } from '../../../test/real-stream.ts';
import { chatWorld, closeWorlds } from './chat-world.ts';
import {
	AttachmentError,
	openAttachment,
	sealAttachment,
	type AttachmentRef
} from './attachments.ts';
import { sendAttachment } from './attachment_send.ts';
import { UploadFailure } from '#lib/media/upload.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

it('says when the flow tests are skipped', () => {
	if (!streamBuilt)
		process.stderr.write(
			'SKIPPED: the sn-mls wasm module is not built, so the flow tests did not run.'
		);
});

async function accepted() {
	const w = await chatWorld();
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	const server = new FakeAttachments();
	server.install();
	return { w, id, server };
}

const SECRET = 'PLAINTEXT-MARKER-0123456789';
const picture = () =>
	new File([new TextEncoder().encode(SECRET.repeat(3000))], 'holiday-secret-name.jpg', {
		type: 'image/jpeg'
	});
const messagePosts = (w: Awaited<ReturnType<typeof accepted>>['w'], id: string) =>
	w.hub.requests.filter((r) => r.method === 'POST' && r.path === `/conversations/${id}/messages`);

describe.skipIf(!streamBuilt)('sending an attachment', { timeout: 60_000 }, () => {
	it('sends an image and a file sealed, registers them and shows both in the log', async () => {
		const { w, id, server } = await accepted();
		const mod = await realStream();
		const doc = new File([new Uint8Array([1, 2, 3, 4, 5])], 'plan.pdf', {
			type: 'application/pdf'
		});
		expect((await sendAttachment(w.chat, mod, id, { file: picture() })).state).toBe('sent');
		expect((await sendAttachment(w.chat, mod, id, { file: doc })).state).toBe('sent');
		expect(server.registered).toHaveLength(2);
		const { entries } = await w.chat.readLog(id, 10);
		const refs = entries.map((e) => e.attachment!);
		expect(refs.map((r) => [r.kind, r.name, r.mime])).toEqual([
			['image', 'holiday-secret-name.jpg', 'image/jpeg'],
			['file', 'plan.pdf', 'application/pdf']
		]);
		expect(entries.every((e) => e.kind === 'attachment' && e.own)).toBe(true);
		// What was sent opens to what was chosen.
		const out = await openAttachment(mod, refs[0], {
			ts: refs[0] ? entries[0].ts : 0,
			now: () => entries[0].ts + 1000
		});
		expect(out.state).toBe('ok');
		if (out.state === 'ok')
			expect(new TextDecoder().decode(await out.blob.arrayBuffer())).toBe(SECRET.repeat(3000));
		expect((await w.chat.rec(id)).outbox).toHaveLength(0);
	});

	it('puts no plaintext byte, name or type in any request body or URL to the media routes', async () => {
		const { w, id, server } = await accepted();
		const mod = await realStream();
		await sendAttachment(w.chat, mod, id, { file: picture() });
		const wire = server.wire().join('\n');
		for (const leak of [SECRET, 'holiday', 'secret-name', '.jpg', 'image/jpeg', 'jpeg'])
			expect(wire, leak).not.toContain(leak);
		const create = server.seen.find((s) => s.url === '/api/v1/uploads')!;
		expect(JSON.parse(new TextDecoder().decode(create.body!))).toEqual({
			purpose: 'chat_attachment',
			byte_size: server.blobs.values().next().value!.length,
			content_type: 'application/octet-stream'
		});
	});

	it('leaves no message, no outbox entry and no registration when the upload fails', async () => {
		const { w, id, server } = await accepted();
		const mod = await realStream();
		server.failCreate = { status: 403, code: 'quota_exceeded', extra: { quota: 'daily' } };
		await expect(sendAttachment(w.chat, mod, id, { file: picture() })).rejects.toBeInstanceOf(
			UploadFailure
		);
		expect(messagePosts(w, id)).toHaveLength(0);
		expect((await w.chat.rec(id)).outbox).toHaveLength(0);
		expect((await w.chat.readLog(id, 10)).entries).toHaveLength(0);
		expect(server.registered).toHaveLength(0);
	});

	it('leaves no message when a chunk fails for good', async () => {
		const { w, id, server } = await accepted();
		const mod = await realStream();
		server.failPut = { times: 99, status: 400 };
		await expect(sendAttachment(w.chat, mod, id, { file: picture() })).rejects.toBeInstanceOf(
			UploadFailure
		);
		expect(messagePosts(w, id)).toHaveLength(0);
		expect((await w.chat.rec(id)).outbox).toHaveLength(0);
	});

	it('discards the upload at once when the person cancels it', async () => {
		const { w, id, server } = await accepted();
		const mod = await realStream();
		const stop = new AbortController();
		await expect(
			sendAttachment(
				w.chat,
				mod,
				id,
				{ file: picture() },
				{ signal: stop.signal, onProgress: () => stop.abort() }
			)
		).rejects.toBeDefined();
		expect(server.discarded).toEqual(['1']);
		expect(messagePosts(w, id)).toHaveLength(0);
	});

	it('discards the upload when a chunk fails for good, and when its registration fails', async () => {
		const first = await accepted();
		first.server.failPut = { times: 99, status: 400 };
		await expect(
			sendAttachment(first.w.chat, await realStream(), first.id, { file: picture() })
		).rejects.toBeInstanceOf(UploadFailure);
		expect(first.server.discarded).toEqual(['1']);
		vi.unstubAllGlobals();

		const second = await accepted();
		second.server.failRegister = 503;
		await expect(
			sendAttachment(second.w.chat, await realStream(), second.id, { file: picture() })
		).rejects.toBeDefined();
		expect(second.server.registered).toHaveLength(0);
		expect(second.server.discarded).toEqual(['1']);
	});

	it('discards nothing when the attachment goes out', async () => {
		const { w, id, server } = await accepted();
		await sendAttachment(w.chat, await realStream(), id, { file: picture() });
		expect(server.discarded).toEqual([]);
	});

	it('refuses by size and type before it seals or sends anything', async () => {
		const { w, id, server } = await accepted();
		const real = await realStream();
		const mod = { ...real, sealed: 0 };
		const sealer = real.StreamSealer;
		mod.StreamSealer = class {
			constructor(k: Uint8Array) {
				mod.sealed += 1;
				return new sealer(k);
			}
		} as typeof sealer;
		const html = new File(['<script>'], 'a.html', { type: 'text/html' });
		await expect(sendAttachment(w.chat, mod, id, { file: html })).rejects.toMatchObject({
			reason: 'type'
		});
		await expect(
			sendAttachment(w.chat, mod, id, { file: new File([], 'empty.png', { type: 'image/png' }) })
		).rejects.toBeInstanceOf(AttachmentError);
		const huge = { size: 200 * 1024 * 1024, type: 'video/mp4', name: 'big.mp4' } as File;
		await expect(sendAttachment(w.chat, mod, id, { file: huge })).rejects.toMatchObject({
			reason: 'too_large'
		});
		expect(mod.sealed).toBe(0);
		expect(server.seen).toHaveLength(0);
		expect(messagePosts(w, id)).toHaveLength(0);
	});

	it('keeps a sealed and registered attachment in the outbox when the message itself fails, and resends it', async () => {
		const { w, id } = await accepted();
		const mod = await realStream();
		w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 1, mode: 'lose' });
		expect((await sendAttachment(w.chat, mod, id, { file: picture() })).state).toBe('unknown');
		const entry = (await w.chat.rec(id)).outbox[0];
		expect(entry.attachment?.kind).toBe('image');
		expect((await w.chat.resend(id, entry.id)).state).toBe('sent');
		const mine = w.hub
			.conv(id)
			.messages.filter(
				(m) => m.sender_device_id === w.hub.myDevice && m.content_type === 'application'
			);
		expect(mine).toHaveLength(1);
	});

	it('reads an attachment from a contact, shows it as one, and opens it', async () => {
		const { w, id, server } = await accepted();
		const mod = await realStream();
		const sealed = await sealAttachment(mod, new Blob([SECRET]));
		const bytes = new Uint8Array(await sealed.blob.arrayBuffer());
		const blob = 'c'.repeat(64) + '.bin';
		server.blobs.set(blob, bytes);
		const ref: AttachmentRef = {
			kind: 'file',
			blob,
			key: sealed.key,
			sha256: sealed.sha256,
			size: SECRET.length,
			mime: 'text/plain',
			name: 'note.txt',
			width: null,
			height: null,
			duration_ms: null
		};
		const msgId = w.hex();
		const plain = new TextEncoder().encode(
			JSON.stringify({
				v: 1,
				type: 'attachment',
				id: msgId,
				ts: w.clock.t,
				...ref,
				thumbhash: null
			})
		);
		const out = JSON.parse(w.bob.client.encrypt(w.hub.conv(id).group_id, plain)) as {
			mls_message: string;
		};
		w.hub.post(w.bob.user, w.bob.deviceId, id, {
			device_id: w.bob.deviceId,
			client_msg_id: msgId,
			mls_message: out.mls_message,
			declared: null,
			welcome: null
		});
		await w.chat.catchUp(id);
		const { entries } = await w.chat.readLog(id, 10);
		const got = entries.find((e) => e.id === msgId)!;
		expect(got.kind).toBe('attachment');
		expect(got.attachment).toEqual(ref);
		expect(got.text).toBe('note.txt');
		const opened = await openAttachment(mod, got.attachment!, { ts: got.ts, now: () => w.clock.t });
		expect(opened.state).toBe('ok');
		expect((await w.chat.list())[0].preview).toBe('note.txt');
	});

	it('shows a malformed attachment as an unsupported message', async () => {
		const { w, id } = await accepted();
		const msgId = w.hex();
		const bad = new TextEncoder().encode(
			JSON.stringify({
				v: 1,
				type: 'attachment',
				id: msgId,
				ts: 1,
				kind: 'image',
				blob: '../x',
				key: 'AA=='
			})
		);
		const out = JSON.parse(w.bob.client.encrypt(w.hub.conv(id).group_id, bad)) as {
			mls_message: string;
		};
		w.hub.post(w.bob.user, w.bob.deviceId, id, {
			device_id: w.bob.deviceId,
			client_msg_id: msgId,
			mls_message: out.mls_message,
			declared: null,
			welcome: null
		});
		await w.chat.catchUp(id);
		const got = (await w.chat.readLog(id, 10)).entries.find((e) => e.id === msgId)!;
		expect(got.kind).toBe('unsupported');
		expect(got.attachment).toBeUndefined();
	});
});
