// A photo picked for a chat goes through the same preparation as a post's photo, so the Exif,
// the GPS position and the maker notes of the original never reach the recipient inside the
// ciphertext (THREAT-MODEL T18 covers posts; this is the chat's copy of it, DECISIONS Revision 64). The browser run checks the real encoder; this checks the wiring.
import { describe, expect, it, vi } from 'vitest';
import { Said } from './attachments.ts';
import { keepsDetails, stripPhoto } from './strip_photo.ts';
import { ATTACH } from './words.ts';

const text = (b: Blob) => b.text();
// A JPEG shaped file whose Exif segment holds a GPS position.
const withGps = () =>
	new File(
		[
			new Uint8Array([0xff, 0xd8, 0xff, 0xe1]),
			'Exif GPSLatitude 46.5191 GPSLongitude 6.5668',
			'pixels'
		],
		'holiday.HEIC.jpeg',
		{ type: 'image/jpeg' }
	);
const clean = async (_: File) => new Blob(['pixels only'], { type: 'image/jpeg' });

describe('a chat photo', () => {
	it('is sent from pixels alone: the GPS tag of the original does not survive', async () => {
		const original = withGps();
		expect(await text(original)).toContain('GPSLatitude');
		const out = await stripPhoto(original, clean);
		expect(await text(out)).toBe('pixels only');
		expect(await text(out)).not.toMatch(/GPS|Exif/);
		expect(out.type).toBe('image/jpeg');
		expect(out.name).toBe('holiday.HEIC.jpg');
	});

	it('is refused, and nothing is sent, when it cannot be prepared', async () => {
		const failing = async () => {
			throw new Error('unreadable');
		};
		const e = await stripPhoto(withGps(), failing).catch((x) => x);
		expect(e).toBeInstanceOf(Said);
		expect(e.message).toBe(ATTACH.photoFailed);
		expect(ATTACH.photoFailed).not.toMatch(/[–—]|\s-\s|--/);
	});

	it.each([
		['video/mp4', 'clip.mp4'],
		['application/pdf', 'a.pdf'],
		['image/gif', 'loop.gif'],
		['image/avif', 'a.avif'],
		['image/svg+xml', 'a.svg'],
		['', 'noext']
	])('leaves %s alone: it has no Exif to strip or must keep its frames', async (type, name) => {
		const file = new File(['bytes'], name, { type });
		const normalize = vi.fn(clean);
		expect(await stripPhoto(file, normalize)).toBe(file);
		expect(normalize).not.toHaveBeenCalled();
	});

	it('goes through it for every photo type the post path takes', async () => {
		for (const type of ['image/jpeg', 'image/png', 'image/webp', 'image/heic', 'image/heif']) {
			const normalize = vi.fn(clean);
			await stripPhoto(new File(['x'], 'p', { type }), normalize);
			expect(normalize, type).toHaveBeenCalledOnce();
		}
	});
});

// DECISIONS Revision 69, W2: every image the client can re-encode is, whichever button picked it,
// and what it cannot re-encode is said so before it is sent.
describe('a photo picked as a file', () => {
	it('is prepared too: a type that arrives empty is read by its name', async () => {
		for (const name of ['IMG_1.HEIC', 'a.jpeg', 'b.PNG', 'c.webp', 'd.heif']) {
			const normalize = vi.fn(clean);
			await stripPhoto(new File(['x'], name, { type: '' }), normalize);
			expect(normalize, name).toHaveBeenCalledOnce();
		}
	});
});

describe('what keeps its details', () => {
	it.each([
		['image/gif', 'loop.gif'],
		['video/mp4', 'clip.mp4'],
		['video/quicktime', 'clip.mov'],
		['video/webm', 'clip.webm'],
		['image/avif', 'a.avif'],
		['image/bmp', 'a.bmp'],
		['image/tiff', 'a.tiff']
	])('%s is said to, before it is sent', (type, name) => {
		expect(keepsDetails(new File(['x'], name, { type }))).toBe(true);
	});

	it.each([
		['image/jpeg', 'a.jpg'],
		['image/png', 'a.png'],
		['image/webp', 'a.webp'],
		['image/heic', 'a.heic'],
		['image/heif', 'a.heif'],
		['', 'IMG_1.HEIC'],
		['image/svg+xml', 'a.svg'],
		['application/pdf', 'a.pdf'],
		['audio/mp4', 'voice']
	])('%s is not: it is re-encoded, refused later, or not a picture or video', (type, name) => {
		expect(keepsDetails(new File(['x'], name, { type }))).toBe(false);
	});
});
