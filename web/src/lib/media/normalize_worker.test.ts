// The worker's own handler, run with stand in canvas tools: what it returns is what the encoder
// produced from the drawn bitmap, never the bytes it was given.
import { describe, expect, it } from 'vitest';
import { normalizeInWorker } from './normalize.worker.ts';

describe('normalizeInWorker', () => {
	function tools(swap = false) {
		const drawn: unknown[] = [];
		const closed: boolean[] = [];
		const tools = {
			decode: async (_file: Blob, o: ImageBitmapOptions) => {
				const bitmap = {
					width: (swap ? o.resizeHeight : o.resizeWidth) ?? 0,
					height: (swap ? o.resizeWidth : o.resizeHeight) ?? 0,
					close: () => closed.push(true)
				};
				return bitmap as unknown as ImageBitmap;
			},
			canvas: (width: number, height: number) =>
				({
					width,
					height,
					getContext: () => ({
						fillStyle: '',
						fillRect: () => {},
						drawImage: (source: unknown) => drawn.push(source)
					}),
					convertToBlob: async () => new Blob(['ENCODED'], { type: 'image/jpeg' })
				}) as unknown as OffscreenCanvas
		};
		return { tools, drawn, closed };
	}

	it('returns the encoder output of the drawn bitmap, not the input bytes', async () => {
		const t = tools();
		const input = new Blob(['ORIGINAL BYTES WITH EXIF'], { type: 'image/jpeg' });
		const { blob } = await normalizeInWorker({ file: input, width: 300, height: 400 }, t.tools);
		expect(blob).not.toBeNull();
		expect(await blob!.text()).toBe('ENCODED');
		expect(await blob!.text()).not.toBe(await input.text());
		expect(t.drawn).toHaveLength(1);
		expect(t.closed).toEqual([true]);
	});

	it('answers null and draws nothing when the bitmap comes back with its sides swapped', async () => {
		const t = tools(true);
		const input = new Blob(['x'], { type: 'image/jpeg' });
		const { blob } = await normalizeInWorker({ file: input, width: 300, height: 400 }, t.tools);
		expect(blob).toBeNull();
		expect(t.drawn).toHaveLength(0);
		expect(t.closed).toEqual([true]);
	});
});
