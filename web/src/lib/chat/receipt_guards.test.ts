// What a received attachment may become, held against a hostile sender. Each test here stands
// for a mutant that no other test killed: svg on the image list (M12), an
// opened blob typed by the sender (M13), the blob path pattern (M15), the recorder left running
// when the thread is left (M17), a name kept as sent (M18) and a kind the sender chose (M20).
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakeAttachments, hexOf } from '../../../test/fake-attachments.ts';
import { realStream, streamBuilt } from '../../../test/real-stream.ts';
import {
	openAttachment,
	parseAttachment,
	sealAttachment,
	shownAs,
	type AttachmentRef
} from './attachments.ts';

afterEach(() => vi.unstubAllGlobals());

const good = {
	kind: 'file',
	blob: 'a'.repeat(64) + '.bin',
	key: 'A'.repeat(43) + '=',
	sha256: 'b'.repeat(64),
	size: 11,
	mime: 'text/plain',
	name: 'note.txt',
	width: null,
	height: null,
	duration_ms: null
};
const ref = (over: Partial<AttachmentRef>): AttachmentRef => ({
	...(good as AttachmentRef),
	...over
});

describe('what a sender may make of a type (M12, M20)', () => {
	it('never draws an svg, whatever kind it was declared as', () => {
		for (const kind of ['image', 'video', 'voice', 'file'] as const)
			expect(shownAs(ref({ kind, mime: 'image/svg+xml' }))).toBe('file');
		expect(parseAttachment({ ...good, kind: 'image', mime: 'image/svg+xml' })?.mime).toBe(
			'image/svg+xml'
		);
	});

	it('does not trust the kind the sender wrote', () => {
		expect(shownAs(ref({ kind: 'image', mime: 'text/html' }))).toBe('file');
		expect(shownAs(ref({ kind: 'video', mime: 'image/png' }))).toBe('file');
		expect(shownAs(ref({ kind: 'voice', mime: 'video/mp4' }))).toBe('file');
		expect(shownAs(ref({ kind: 'file', mime: 'image/png' }))).toBe('file');
		expect(shownAs(ref({ kind: 'image', mime: 'image/png' }))).toBe('image');
		expect(shownAs(ref({ kind: 'voice', mime: 'audio/mp4' }))).toBe('voice');
		expect(shownAs(ref({ kind: 'video', mime: 'video/mp4' }))).toBe('video');
	});
});

describe('the blob a message names (M15)', () => {
	it.each([
		'../etc/passwd',
		'../' + 'a'.repeat(64) + '.bin',
		'https://evil.example/' + 'a'.repeat(64) + '.bin',
		'javascript:alert(1)',
		'data:text/html,x',
		'a'.repeat(4) + '.bin',
		'A'.repeat(64) + '.bin',
		'a'.repeat(64) + '.bin/x',
		'a'.repeat(64)
	])('is no attachment: %s', (blob) => {
		expect(parseAttachment({ ...good, blob })).toBeNull();
	});
	it('takes the name the server gives', () => {
		expect(parseAttachment(good)?.blob).toBe(good.blob);
	});
});

describe('the name a message carries (M18)', () => {
	it('loses folders, control and direction characters, and is cut at 120 characters', () => {
		expect(parseAttachment({ ...good, name: '..\\..\\evil/c:\\x.txt' })?.name).toBe('x.txt');
		expect(parseAttachment({ ...good, name: 'a/b/c.txt' })?.name).toBe('c.txt');
		expect(parseAttachment({ ...good, name: 'report\u202Etxt.exe' })?.name).toBe('reporttxt.exe');
		expect(parseAttachment({ ...good, name: 'a\u0000b\nc.txt' })?.name).toBe('abc.txt');
		expect(parseAttachment({ ...good, name: 'n'.repeat(5000) })?.name).toHaveLength(120);
		expect(parseAttachment({ ...good, name: '..' })?.name).toBeNull();
	});
});

describe.skipIf(!streamBuilt)('the blob an opened attachment becomes (M13)', () => {
	it.each([
		['text/html', 'file'],
		['image/svg+xml', 'image'],
		['application/xhtml+xml', 'file'],
		['application/pdf', 'file']
	] as const)('is typed as a download, not as %s, for kind %s', async (mime, kind) => {
		const mod = await realStream();
		const server = new FakeAttachments();
		server.install();
		const body = new TextEncoder().encode('<script>1</script>');
		const sealed = await sealAttachment(mod, new Blob([body]));
		const bytes = new Uint8Array(await sealed.blob.arrayBuffer());
		const blob = `${hexOf(bytes)}.bin`;
		server.blobs.set(blob, bytes);
		const out = await openAttachment(
			mod,
			ref({ kind, blob, key: sealed.key, sha256: sealed.sha256, size: body.length, mime }),
			{ ts: 1_000, now: () => 2_000 }
		);
		expect(out.state).toBe('ok');
		if (out.state === 'ok') expect(out.blob.type).toBe('application/octet-stream');
	});

	it('keeps the type of an image the browser may draw', async () => {
		const mod = await realStream();
		const server = new FakeAttachments();
		server.install();
		const body = new Uint8Array([1, 2, 3, 4]);
		const sealed = await sealAttachment(mod, new Blob([body]));
		const bytes = new Uint8Array(await sealed.blob.arrayBuffer());
		const blob = `${hexOf(bytes)}.bin`;
		server.blobs.set(blob, bytes);
		const out = await openAttachment(
			mod,
			ref({
				kind: 'image',
				blob,
				key: sealed.key,
				sha256: sealed.sha256,
				size: 4,
				mime: 'image/png'
			}),
			{ ts: 1_000, now: () => 2_000 }
		);
		expect(out.state === 'ok' && out.blob.type).toBe('image/png');
	});
});

describe('leaving the thread mid recording (M17)', () => {
	const src = readFileSync(
		fileURLToPath(new URL('../components/VoiceRecorder.svelte', import.meta.url)),
		'utf8'
	);
	it('cancels the session when the recorder is destroyed, so the microphone track ends', () => {
		const block = /onDestroy\(\(\) => \{([^}]*)\}\);/.exec(src)?.[1] ?? '';
		expect(block).toMatch(/session\?\.cancel\(\)/);
		expect(block).toMatch(/stopTick\(\)/);
	});
});
