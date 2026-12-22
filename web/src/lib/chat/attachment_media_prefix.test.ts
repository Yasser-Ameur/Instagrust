// Where a sealed attachment is fetched from. In production the media host is another origin, and
// GET /meta says where (`public_media_prefix`, DECISIONS Revision 66); with no answer kept, or an
// answer without the field, the app falls back to its own origin's /m/ path, which the
// development proxy and a single host deployment serve.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const BLOB = 'abcd' + 'e'.repeat(60) + '.bin';

let attachmentUrl: typeof import('./attachments.ts').attachmentUrl;
let setMediaPrefix: typeof import('../media_prefix.ts').setMediaPrefix;
beforeEach(async () => {
	vi.resetModules();
	({ attachmentUrl } = await import('./attachments.ts'));
	({ setMediaPrefix } = await import('../media_prefix.ts'));
});

// The chat layout hands over what GET /meta reported once it has the answer.
const layout = readFileSync(
	fileURLToPath(new URL('../../routes/(app)/chat/+layout.svelte', import.meta.url)),
	'utf8'
);

describe('attachmentUrl', () => {
	it('uses the media prefix GET /meta reports', async () => {
		setMediaPrefix('https://media.example.test/m/');
		expect(attachmentUrl(BLOB)).toBe(`https://media.example.test/m/ab/cd/${BLOB}`);
	});

	it('falls back to the app origin before any answer has been kept', () => {
		expect(attachmentUrl(BLOB)).toBe(`/m/ab/cd/${BLOB}`);
	});

	it('falls back to the app origin when the answer carries no prefix', () => {
		setMediaPrefix(undefined);
		expect(attachmentUrl(BLOB)).toBe(`/m/ab/cd/${BLOB}`);
	});

	it('falls back when the prefix is not a string', () => {
		setMediaPrefix(7);
		expect(attachmentUrl(BLOB)).toBe(`/m/ab/cd/${BLOB}`);
	});

	it('is given the prefix by the chat layout from the answer of GET /meta', () => {
		expect(layout).toMatch(/if \(m\) setMediaPrefix\(m\.public_media_prefix\);/);
	});
});
