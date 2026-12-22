// A blob is kept for the span the operator set, 30 days unless changed (DESIGN 4.10.9). A message
// older than that, or a blob the server no
// longer has, shows "Attachment expired", asks the server for nothing, and offers no button.
import type { Meta } from '#lib/api/types.ts';
import { legalMeta } from '../../../test/fixtures/legal_meta.ts';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { FakeAttachments } from '../../../test/fake-attachments.ts';
import { ATTACH } from './words.ts';
import AttachmentBubble from '../components/AttachmentBubble.svelte';
import { EXPIRY_MS, isExpired, openAttachment, type AttachmentRef } from './attachments.ts';

let kept: Meta | null = null;
vi.mock('#lib/meta.ts', () => ({ keptMeta: () => kept }));

afterEach(() => {
	vi.unstubAllGlobals();
	kept = null;
});

const NOW = 1_800_000_000_000;
const DAY = 86_400_000;
const ref: AttachmentRef = {
	kind: 'image',
	blob: 'a'.repeat(64) + '.bin',
	key: 'A'.repeat(43) + '=',
	sha256: 'b'.repeat(64),
	size: 1000,
	mime: 'image/png',
	name: 'x.png',
	width: null,
	height: null,
	duration_ms: null
};
const entry = (ts: number) => ({
	seq: 3,
	id: 'm1',
	user: '9',
	ts,
	own: false,
	kind: 'attachment' as const,
	text: 'Photo',
	attachment: ref
});

describe('attachment expiry', () => {
	it('uses the thirty days of the server', () => {
		expect(EXPIRY_MS).toBe(30 * DAY);
	});
	it('expires at thirty days and not a moment before', () => {
		expect(isExpired(NOW - 30 * DAY + 1, NOW)).toBe(false);
		expect(isExpired(NOW - 30 * DAY, NOW)).toBe(true);
		expect(isExpired(NOW - 45 * DAY, NOW)).toBe(true);
	});
	it('follows the span the server answered, longer or shorter than the default', () => {
		kept = legalMeta();
		expect(isExpired(NOW - 14 * DAY + 1, NOW)).toBe(false);
		expect(isExpired(NOW - 14 * DAY, NOW)).toBe(true);
		kept = legalMeta({ retention: { ...legalMeta().retention!, chat_message_days: 90 } });
		expect(isExpired(NOW - 45 * DAY, NOW)).toBe(false);
		expect(isExpired(NOW - 90 * DAY, NOW)).toBe(true);
	});
	it('reads a message from the future as not expired', () => {
		expect(isExpired(NOW + DAY, NOW)).toBe(false);
	});
});

describe('the expired label', () => {
	it('says Attachment expired, with no button, for a message of 31 days ago', () => {
		const { body } = render(AttachmentBubble, {
			props: { entry: entry(NOW - 31 * DAY), now: () => NOW }
		});
		expect(ATTACH.expired).toBe('Attachment expired');
		expect(body).toContain('Attachment expired');
		expect(body).not.toContain('<button');
	});
	it('offers a button for a message of 29 days ago', () => {
		const { body } = render(AttachmentBubble, {
			props: { entry: entry(NOW - 29 * DAY), now: () => NOW }
		});
		expect(body).toContain('<button');
		expect(body).not.toContain('Attachment expired');
	});
	it('asks the server for nothing when the message is past thirty days', async () => {
		const server = new FakeAttachments();
		server.install();
		const out = await openAttachment({} as never, ref, { ts: NOW - 31 * DAY, now: () => NOW });
		expect(out).toEqual({ state: 'expired' });
		expect(server.seen).toHaveLength(0);
	});
	it('reads a 404 from the media host as expired, whatever the date says', async () => {
		const server = new FakeAttachments();
		server.install();
		const out = await openAttachment({} as never, ref, { ts: NOW - DAY, now: () => NOW });
		expect(out).toEqual({ state: 'expired' });
		expect(server.seen).toHaveLength(1);
	});
});
