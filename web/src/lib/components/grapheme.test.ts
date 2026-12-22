// The avatar's initial: the first grapheme, read with one segmenter for the whole page. Building
// a segmenter per avatar was most of the script time of a feed page arriving on a slow phone.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { firstGrapheme } from './grapheme.ts';

afterEach(() => vi.restoreAllMocks());

describe('first grapheme', () => {
	it('keeps an emoji or a letter with its marks whole', () => {
		expect(firstGrapheme('👩‍💻 dev')).toBe('👩‍💻');
		expect(firstGrapheme('éa')).toBe('é');
		expect(firstGrapheme('')).toBe('');
	});

	it('builds one segmenter for any number of avatars', () => {
		const made = vi.spyOn(Intl, 'Segmenter');
		for (let i = 0; i < 40; i++) firstGrapheme(`user${i}`);
		expect(made.mock.calls.length).toBeLessThanOrEqual(1);
	});

	it('reads a plain ASCII start without a segmenter, whose first use is slow', () => {
		const segment = vi.spyOn(Intl.Segmenter.prototype, 'segment');
		expect(firstGrapheme('ada')).toBe('a');
		expect(firstGrapheme('a')).toBe('a');
		expect(segment).not.toHaveBeenCalled();
		expect(firstGrapheme('e\u0301x')).toBe('e\u0301');
	});
});
