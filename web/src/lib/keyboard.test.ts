// The header and the phone bar step aside only while the on screen keyboard shows: a field with
// focus is not enough, because a hardware keyboard on a touch screen opens none, and hiding them
// then would leave Shift+Tab nothing to reach. Measuring reads the window's inner height, which
// forces a layout; the first touch scroll fires a visual viewport resize, and that read added a
// forced layout to a task of 103 to 117 ms at 4x CPU. A keyboard opens only for a field
// with focus, so with no field focused and no keyboard shown nothing is measured.
import { describe, expect, it } from 'vitest';
import { KEYBOARD_SHARE, keyboardSeen, type Seen } from './keyboard.ts';

// At focus, before any keyboard: the layout and the visual viewport are the full screen.
const focused = (width: number, height: number): Seen => keyboardSeen(null, width, height, height);

describe('whether the on screen keyboard shows', () => {
	it('sees no keyboard when a field takes focus and nothing shrinks, as with a hardware keyboard', () => {
		const seen = focused(768, 1024);
		expect(seen.shown).toBe(false);
		expect(keyboardSeen(seen, 768, 1024, 1024).shown).toBe(false);
	});

	it('sees a keyboard that shrinks the visual viewport alone (Chrome, Safari)', () => {
		const seen = focused(390, 844);
		expect(keyboardSeen(seen, 390, 506, 844).shown).toBe(true);
	});

	it('sees a keyboard that shrinks the layout viewport with it (Firefox), from the height at focus', () => {
		const seen = focused(390, 844);
		expect(keyboardSeen(seen, 390, 506, 506).shown).toBe(true);
	});

	it('takes a share of the height, so the same rule holds at 200 percent zoom', () => {
		// 422 x 195 CSS px is 844 x 390 at 200 percent; a 55 percent keyboard is 107 px.
		expect(keyboardSeen(focused(422, 195), 422, 88, 195).shown).toBe(true);
		// The browser's toolbar, 56 device px, is 28 CSS px there.
		expect(keyboardSeen(focused(422, 195), 422, 167, 195).shown).toBe(false);
	});

	it('draws the line at a fifth of the height: 149 of 750 px is a toolbar, 151 a keyboard', () => {
		expect(KEYBOARD_SHARE).toBe(0.2);
		expect(keyboardSeen(focused(400, 750), 400, 750 - 149, 750).shown).toBe(false);
		expect(keyboardSeen(focused(400, 750), 400, 750 - 151, 750).shown).toBe(true);
	});

	it('sees the keyboard close with focus held, so the header comes back', () => {
		const open = keyboardSeen(focused(390, 844), 390, 506, 506);
		expect(keyboardSeen(open, 390, 844, 844).shown).toBe(false);
	});

	it('measures the full height again after a rotation', () => {
		const portrait = focused(390, 844);
		const landscape = keyboardSeen(portrait, 844, 390, 390);
		expect(landscape.shown).toBe(false);
		expect(keyboardSeen(landscape, 844, 176, 390).shown).toBe(true);
		expect(keyboardSeen(landscape, 844, 176, 176).shown).toBe(true);
	});

	it('keeps a keyboard shown through a rotation when the layout shrank with it', () => {
		const open = keyboardSeen(focused(390, 844), 390, 506, 506);
		const turned = keyboardSeen(open, 844, 176, 176);
		expect(turned.shown).toBe(true);
		// Once it closes the layout grows back.
		expect(keyboardSeen(turned, 844, 390, 390).shown).toBe(false);
	});

	it('measures a keyboard shown in the visual viewport alone afresh after a rotation', () => {
		const open = keyboardSeen(focused(390, 844), 390, 506, 844);
		const turned = keyboardSeen(open, 844, 176, 390);
		expect(turned.shown).toBe(true);
		expect(keyboardSeen(turned, 844, 390, 390).shown).toBe(false);
	});
});
