// A received attachment is checked against the SHA-256 in the message BEFORE the stream is opened,
// and a mismatch is refused and never handed on (DESIGN 4.10.9, THREAT-MODEL section 9, the row
// "Client: attachment and archive open"). Runs on the real sn-mls module.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakeAttachments, hexOf } from '../../../test/fake-attachments.ts';
import { counting, realStream, streamBuilt } from '../../../test/real-stream.ts';
import { openAttachment, sealAttachment, type AttachmentRef } from './attachments.ts';

afterEach(() => vi.unstubAllGlobals());

it('says when the attachment tests are skipped', () => {
	if (!streamBuilt)
		process.stderr.write(
			'SKIPPED: the sn-mls wasm module is not built, so the tamper tests did not run.'
		);
});

const NOW = 1_800_000_000_000;
const text = new TextEncoder().encode('a photo of a cat, 200 KB of it'.repeat(9000));

async function stored(server: FakeAttachments, mod: Awaited<ReturnType<typeof realStream>>) {
	const sealed = await sealAttachment(mod, new Blob([text]));
	const bytes = new Uint8Array(await sealed.blob.arrayBuffer());
	const blob = `${hexOf(bytes)}.bin`;
	server.blobs.set(blob, bytes);
	const ref: AttachmentRef = {
		kind: 'image',
		blob,
		key: sealed.key,
		sha256: sealed.sha256,
		size: text.length,
		mime: 'image/jpeg',
		name: 'cat.jpg',
		width: null,
		height: null,
		duration_ms: null
	};
	return { ref, bytes };
}

describe.skipIf(!streamBuilt)('opening a received attachment', () => {
	it('opens an untouched blob to the bytes that were sealed', async () => {
		const mod = counting(await realStream());
		const server = new FakeAttachments();
		server.install();
		const { ref } = await stored(server, mod);
		const out = await openAttachment(mod, ref, { ts: NOW - 1000, now: () => NOW });
		expect(out.state).toBe('ok');
		if (out.state !== 'ok') return;
		expect(new Uint8Array(await out.blob.arrayBuffer())).toEqual(text);
	});

	it('refuses a blob with one flipped byte, before any stream is opened', async () => {
		const mod = counting(await realStream());
		const server = new FakeAttachments();
		server.install();
		const { ref, bytes } = await stored(server, mod);
		const bad = bytes.slice();
		bad[Math.floor(bad.length / 2)] ^= 1;
		server.blobs.set(ref.blob, bad);
		const out = await openAttachment(mod, ref, { ts: NOW - 1000, now: () => NOW });
		expect(out).toEqual({ state: 'tampered' });
		expect(mod.opened).toBe(0);
	});

	it('refuses a blob cut short and one with a byte added', async () => {
		const mod = counting(await realStream());
		const server = new FakeAttachments();
		server.install();
		const { ref, bytes } = await stored(server, mod);
		for (const bad of [bytes.slice(0, bytes.length - 1), new Uint8Array([...bytes, 0])]) {
			server.blobs.set(ref.blob, bad);
			expect(await openAttachment(mod, ref, { ts: NOW - 1000, now: () => NOW })).toEqual({
				state: 'tampered'
			});
		}
		expect(mod.opened).toBe(0);
	});

	it('refuses a blob whose hash was made to match but whose stream does not open', async () => {
		const mod = counting(await realStream());
		const server = new FakeAttachments();
		server.install();
		const { ref, bytes } = await stored(server, mod);
		const bad = bytes.slice();
		bad[bad.length - 3] ^= 1;
		server.blobs.set(ref.blob, bad);
		const lying = { ...ref, sha256: hexOf(bad) };
		expect(await openAttachment(mod, lying, { ts: NOW - 1000, now: () => NOW })).toEqual({
			state: 'tampered'
		});
		expect(mod.opened).toBe(1);
	});

	it('refuses a blob sealed under another key', async () => {
		const mod = await realStream();
		const server = new FakeAttachments();
		server.install();
		const { ref } = await stored(server, mod);
		const other = await sealAttachment(mod, new Blob([text]));
		const wrongKey = { ...ref, key: other.key };
		expect(await openAttachment(mod, wrongKey, { ts: NOW - 1000, now: () => NOW })).toEqual({
			state: 'tampered'
		});
	});

	it('hands no plaintext on in any refusal', async () => {
		const mod = await realStream();
		const server = new FakeAttachments();
		server.install();
		const { ref, bytes } = await stored(server, mod);
		const bad = bytes.slice();
		bad[20] ^= 0xff;
		server.blobs.set(ref.blob, bad);
		const out = await openAttachment(mod, ref, { ts: NOW - 1000, now: () => NOW });
		expect(Object.keys(out)).toEqual(['state']);
	});
});
