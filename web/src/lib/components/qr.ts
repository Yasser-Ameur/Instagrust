// The QR code of a link code, as a matrix of dark and light modules. The library is
// qrcode-generator (DESIGN 6.6); the drawing is ours, so the screen can scale it with CSS and the
// test can read it back with the scanner library.
import qrcode from 'qrcode-generator';

// Error correction L (a screen shows it clean, and fewer modules means larger ones), the type picked by the library for the length of the text.
export function qrMatrix(text: string): boolean[][] {
	const code = qrcode(0, 'L');
	code.addData(text, 'Byte');
	code.make();
	const size = code.getModuleCount();
	return Array.from({ length: size }, (_, r) =>
		Array.from({ length: size }, (_, c) => code.isDark(r, c))
	);
}

// The matrix as an SVG path of one square a dark module, in module units.
export function qrPath(matrix: boolean[][]): string {
	let out = '';
	matrix.forEach((row, r) => {
		let c = 0;
		while (c < row.length) {
			if (!row[c]) {
				c += 1;
				continue;
			}
			let end = c;
			while (end < row.length && row[end]) end += 1;
			out += `M${c} ${r}h${end - c}v1h${c - end}z`;
			c = end;
		}
	});
	return out;
}

// The matrix as RGBA pixels with a quiet zone of `quiet` modules, for a test and for the scanner.
export function qrPixels(
	matrix: boolean[][],
	scale: number,
	quiet: number
): { data: Uint8ClampedArray; width: number; height: number } {
	const side = (matrix.length + quiet * 2) * scale;
	const data = new Uint8ClampedArray(side * side * 4).fill(255);
	matrix.forEach((row, r) =>
		row.forEach((dark, c) => {
			if (!dark) return;
			for (let y = 0; y < scale; y++)
				for (let x = 0; x < scale; x++) {
					const at = (((r + quiet) * scale + y) * side + (c + quiet) * scale + x) * 4;
					data[at] = data[at + 1] = data[at + 2] = 0;
				}
		})
	);
	return { data, width: side, height: side };
}

// The side of a QR code drawn on a page, in CSS pixels: the largest whole multiple of `modules`
// (the matrix and its quiet zone) that fits `available`, capped at `max`. A module that is a whole
// number of pixels has clean edges at pixel ratio 1 and 2, which a phone camera needs. Never below
// one pixel a module; 0 while the room is not known.
export function qrSidePx(available: number, modules: number, max: number): number {
	if (!(available > 0) || modules <= 0) return 0;
	return Math.max(1, Math.floor(Math.min(available, max) / modules)) * modules;
}
