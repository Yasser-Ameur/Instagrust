// Decoding at a size and encoding to JPEG on a canvas, shared by the page and the normalisation
// worker (normalize.ts says why each step is done this way).

export const JPEG_QUALITY = 0.9;

type AnyCanvas = OffscreenCanvas | HTMLCanvasElement;

// The browser functions the encoder uses, injectable so the worker's handler can be tested.
export type EncodeTools = {
	decode(file: Blob, options: ImageBitmapOptions): Promise<ImageBitmap>;
	canvas(width: number, height: number): AnyCanvas;
};

export function canvas(width: number, height: number): AnyCanvas {
	if (typeof OffscreenCanvas === 'function') return new OffscreenCanvas(width, height);
	const c = document.createElement('canvas');
	c.width = width;
	c.height = height;
	return c;
}

const browserTools: EncodeTools = {
	decode: (file, options) => createImageBitmap(file, options),
	canvas
};

function encode(c: AnyCanvas): Promise<Blob | null> {
	if ('convertToBlob' in c) return c.convertToBlob({ type: 'image/jpeg', quality: JPEG_QUALITY });
	return new Promise((resolve) => c.toBlob(resolve, 'image/jpeg', JPEG_QUALITY));
}

// Draws onto opaque white, so transparent pixels come out white rather than black in the JPEG.
// Returns false when the canvas gives no 2d context.
function paintOnWhite(
	c: AnyCanvas,
	source: CanvasImageSource,
	width: number,
	height: number,
	scale: boolean
): boolean {
	const ctx = c.getContext('2d', { alpha: false }) as
		CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D | null;
	if (!ctx) return false;
	ctx.fillStyle = '#ffffff';
	ctx.fillRect(0, 0, width, height);
	if (scale) ctx.drawImage(source, 0, 0, width, height);
	else ctx.drawImage(source, 0, 0);
	return true;
}

// Paints a source onto a new white canvas of the size and encodes it; the canvas gives its pixel
// memory back at once afterwards rather than at collection.
export async function paintAndEncode(
	source: CanvasImageSource,
	width: number,
	height: number,
	scale: boolean
): Promise<Blob | null> {
	const out = canvas(width, height);
	try {
		if (!paintOnWhite(out, source, width, height, scale)) return null;
		return await encode(out);
	} finally {
		out.width = 0;
		out.height = 0;
	}
}

// Decodes the file once, turned by its Exif orientation and scaled to the size, draws it, closes
// the bitmap and encodes. Null when this context cannot decode at a size, or when the bitmap's
// shape is not the expected one (its sides swapped, or another aspect ratio, as when a browser
// applies the orientation differently from the image element): scaling it would stretch or turn
// the picture, so the caller uses the image element instead.
export async function encodeAt(
	file: Blob,
	width: number,
	height: number,
	tools: EncodeTools = browserTools
): Promise<Blob | null> {
	if (tools === browserTools && typeof createImageBitmap !== 'function') return null;
	let bitmap: ImageBitmap;
	try {
		bitmap = await tools.decode(file, {
			imageOrientation: 'from-image',
			resizeWidth: width,
			resizeHeight: height,
			resizeQuality: 'high'
		});
	} catch {
		return null;
	}
	let open: ImageBitmap | null = bitmap;
	const out = tools.canvas(width, height);
	try {
		const exact = bitmap.width === width && bitmap.height === height;
		const sameShape =
			Math.abs(bitmap.width * height - bitmap.height * width) <= 0.01 * width * height;
		if (!exact && !sameShape) return null;
		if (!paintOnWhite(out, bitmap, width, height, !exact)) return null;
		// Closed before encoding, so only the canvas holds pixels while the encoder runs.
		bitmap.close();
		open = null;
		return await encode(out);
	} finally {
		open?.close();
		out.width = 0;
		out.height = 0;
	}
}
