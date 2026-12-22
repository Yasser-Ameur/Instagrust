// Measuring a list forces a layout of the whole page, so the measures skip the cases whose answer
// is known without it. A stand in list counts the measurements.
import { describe, expect, it } from 'vitest';
import { leadingHeight } from './anchor.ts';

function list(ids: string[]) {
	let measured = 0;
	const items = ids.map((id, i) => ({
		dataset: { entry: id },
		getBoundingClientRect: () => {
			measured++;
			return { top: i * 100 } as DOMRect;
		}
	}));
	const el = { querySelectorAll: () => items } as unknown as HTMLElement;
	return { el, measured: () => measured };
}

describe('leading height', () => {
	it('measures the posts above the first one kept', () => {
		const l = list(['a', 'b', 'c']);
		expect(leadingHeight(l.el, new Set(['c']))).toBe(200);
	});

	it('answers 0 without measuring when nothing is kept, as on the first page', () => {
		const l = list(['a', 'b', 'c']);
		expect(leadingHeight(l.el, new Set())).toBe(0);
		expect(l.measured()).toBe(0);
	});
});
