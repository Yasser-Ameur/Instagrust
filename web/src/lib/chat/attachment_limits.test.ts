// Size and type limits are checked before anything is sealed, hashed or uploaded.
import { describe, expect, it } from 'vitest';
import { MAX_SEALED_BYTES, describeFile, sealedSize, safeName } from './attachments.ts';

const file = (size: number, type: string, name = 'a.bin') => ({ size, type, name });

describe('attachment limits', () => {
	it('computes the sealed size of DESIGN 4.10.9', () => {
		expect(sealedSize(0)).toBe(16 + 16);
		expect(sealedSize(1)).toBe(16 + 1 + 16);
		expect(sealedSize(65_536)).toBe(16 + 65_536 + 16);
		expect(sealedSize(65_537)).toBe(16 + 65_537 + 32);
	});
	it('refuses an empty file', () => {
		expect(describeFile(file(0, 'image/png'))).toEqual({ ok: false, reason: 'empty' });
	});
	it('refuses a file whose sealed form passes 100 MiB, and takes the largest that fits', () => {
		expect(MAX_SEALED_BYTES).toBe(104_857_600);
		expect(describeFile(file(104_857_600, 'application/pdf'))).toEqual({
			ok: false,
			reason: 'too_large'
		});
		let fit = 104_857_600 - 16 - 16 * 1600;
		while (sealedSize(fit + 1) <= MAX_SEALED_BYTES) fit += 1;
		expect(describeFile(file(fit, 'application/pdf')).ok).toBe(true);
		expect(describeFile(file(fit + 1, 'application/pdf'))).toEqual({
			ok: false,
			reason: 'too_large'
		});
	});
	it.each([
		['text/html', 'page.html'],
		['image/svg+xml', 'logo.svg'],
		['application/xhtml+xml', 'a.xhtml'],
		['text/javascript', 'a.js'],
		['', 'sneaky.HTML'],
		['application/octet-stream', 'logo.svg']
	])('refuses active content (%s, %s)', (type, name) => {
		expect(describeFile(file(10, type, name))).toEqual({ ok: false, reason: 'type' });
	});
	it('sorts the rest by what the browser can show safely', () => {
		expect(describeFile(file(10, 'image/jpeg', 'a.jpg'))).toMatchObject({
			ok: true,
			kind: 'image'
		});
		expect(describeFile(file(10, 'image/webp'))).toMatchObject({ ok: true, kind: 'image' });
		expect(describeFile(file(10, 'video/mp4'))).toMatchObject({ ok: true, kind: 'video' });
		expect(describeFile(file(10, 'video/quicktime'))).toMatchObject({ ok: true, kind: 'video' });
		expect(describeFile(file(10, 'image/tiff'))).toMatchObject({ ok: true, kind: 'file' });
		expect(describeFile(file(10, 'application/pdf'))).toMatchObject({ ok: true, kind: 'file' });
		expect(describeFile(file(10, ''))).toMatchObject({
			ok: true,
			kind: 'file',
			mime: 'application/octet-stream'
		});
	});
	it('keeps no more of a name than a plain file name', () => {
		expect(safeName('../../etc/passwd')).toBe('passwd');
		expect(safeName('C:\\Users\\me\\cat.jpg')).toBe('cat.jpg');
		expect(safeName('a\u0000b\u202ec.txt')).toBe('abc.txt');
		expect(safeName('x'.repeat(400))!.length).toBeLessThanOrEqual(120);
		expect(safeName('')).toBeNull();
		expect(safeName('   ')).toBeNull();
	});
});
