// A picture picked for a chat, whichever button picked it, is prepared like a post's photo
// (normalizePhoto): decoded, turned upright, encoded again from pixels alone, so no Exif, GPS
// position or maker note goes to the recipient inside the ciphertext. The preparation is loaded
// only when a picture is picked, so the thread screen does not carry it. What the client cannot
// re-encode (a GIF, a video, an image type the helper does not read) goes as picked and keeps
// whatever it carries, so the screen says so first (`keepsDetails`, DECISIONS Revision 69, W2).
// Documents and every other file are not pictures and go as they are.
import { normalizePhoto } from '#lib/media/normalize.ts';
import { Said } from './attachments.ts';
import { ATTACH } from './words.ts';

export type Normalize = (file: File) => Promise<Blob>;

const defaultNormalize: Normalize = (file) => normalizePhoto(file);

// What the helper reads and writes again. A type the browser left empty is read by the name.
const PHOTO_TYPE = /^image\/(jpeg|png|webp|heic|heif)$/;
const PHOTO_NAME = /\.(jpe?g|png|webp|heic|heif)$/i;

const isPhoto = (file: File): boolean =>
	PHOTO_TYPE.test(file.type) || (file.type === '' && PHOTO_NAME.test(file.name));

// True for a file the client cannot make again from pixels and that can hold a position or a
// device: a video, a GIF, any other picture. An svg is refused later and is not asked about.
export function keepsDetails(file: File): boolean {
	if (file.type.startsWith('video/')) return true;
	return file.type.startsWith('image/') && !isPhoto(file) && file.type !== 'image/svg+xml';
}

export async function stripPhoto(
	file: File,
	normalize: Normalize = defaultNormalize
): Promise<File> {
	if (!isPhoto(file)) return file;
	let blob: Blob;
	try {
		blob = await normalize(file);
	} catch {
		throw new Said(ATTACH.photoFailed);
	}
	const stem = file.name.replace(/\.[^./\\]*$/, '');
	return new File([blob], `${stem || 'photo'}.jpg`, { type: 'image/jpeg' });
}
