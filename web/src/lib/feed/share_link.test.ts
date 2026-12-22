import { describe, expect, it, vi } from 'vitest';
import { SHARE_WORDS, shareLink } from './share_link.ts';

const URL_OF = 'https://example.test/u/ada';

describe('Share profile', () => {
	it('opens the share sheet where the browser has one', async () => {
		const share = vi.fn().mockResolvedValue(undefined);
		const writeText = vi.fn();
		expect(await shareLink(URL_OF, { share, clipboard: { writeText } })).toBe('shared');
		expect(share).toHaveBeenCalledWith({ url: URL_OF });
		expect(writeText).not.toHaveBeenCalled();
	});

	it('copies the link when there is no share sheet, and says so in words', async () => {
		const writeText = vi.fn().mockResolvedValue(undefined);
		const outcome = await shareLink(URL_OF, { clipboard: { writeText } });
		expect(outcome).toBe('copied');
		expect(writeText).toHaveBeenCalledWith(URL_OF);
		expect(SHARE_WORDS[outcome]).toBe('Link copied.');
	});

	it('says nothing when the user closes the sheet', async () => {
		const share = vi.fn().mockRejectedValue(new DOMException('closed', 'AbortError'));
		const writeText = vi.fn();
		const outcome = await shareLink(URL_OF, { share, clipboard: { writeText } });
		expect(outcome).toBe('cancelled');
		expect(SHARE_WORDS[outcome]).toBe('');
		expect(writeText).not.toHaveBeenCalled();
	});

	it('copies the link when the sheet refuses for another reason', async () => {
		const share = vi.fn().mockRejectedValue(new DOMException('no', 'NotAllowedError'));
		const writeText = vi.fn().mockResolvedValue(undefined);
		expect(await shareLink(URL_OF, { share, clipboard: { writeText } })).toBe('copied');
	});

	it('reports a failure when neither way works', async () => {
		expect(await shareLink(URL_OF, {})).toBe('failed');
		const writeText = vi.fn().mockRejectedValue(new Error('denied'));
		const outcome = await shareLink(URL_OF, { clipboard: { writeText } });
		expect(outcome).toBe('failed');
		expect(SHARE_WORDS[outcome]).toMatch(/could not/);
	});
});
