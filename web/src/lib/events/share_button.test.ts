import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { sharePost, type ShareNavigator } from './share.ts';

// The share button: the Web Share API where the browser has it, else the link
// copied to the clipboard, then POST /posts/{post_id}/share once, with the feed page's request id.
// A share the user cancels records nothing, and a link nobody could copy records nothing either.

type Call = { url: string; init: RequestInit };

const RID = 'ab'.repeat(16);
const URL_7 = 'https://app.example.org/p/7';
let calls: Call[];

beforeEach(() => {
	calls = [];
	vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
		calls.push({ url, init });
		return new Response(null, { status: 204 });
	});
});

afterEach(() => vi.unstubAllGlobals());

const shares = () => calls.filter((c) => c.url === '/api/v1/posts/7/share');

function domError(name: string): Error {
	const e = new Error(name);
	e.name = name;
	return e;
}

describe('sharePost', () => {
	it('uses the Web Share API when present and records the share once', async () => {
		const share = vi.fn(async () => {});
		const writeText = vi.fn(async () => {});
		const nav: ShareNavigator = { share, clipboard: { writeText } };
		expect(await sharePost('7', RID, URL_7, nav)).toBe('shared');
		expect(share).toHaveBeenCalledWith({ url: URL_7 });
		expect(writeText).not.toHaveBeenCalled();
		expect(shares()).toHaveLength(1);
		expect(shares()[0].init.method).toBe('POST');
		expect(JSON.parse(String(shares()[0].init.body))).toEqual({ request_id: RID });
	});

	it('copies the link without the Web Share API and records the share once', async () => {
		const writeText = vi.fn(async () => {});
		expect(await sharePost('7', undefined, URL_7, { clipboard: { writeText } })).toBe('copied');
		expect(writeText).toHaveBeenCalledWith(URL_7);
		expect(shares()).toHaveLength(1);
		expect(JSON.parse(String(shares()[0].init.body))).toEqual({ request_id: null });
	});

	it('records nothing when the user cancels the share sheet', async () => {
		const writeText = vi.fn(async () => {});
		const nav: ShareNavigator = {
			share: async () => Promise.reject(domError('AbortError')),
			clipboard: { writeText }
		};
		expect(await sharePost('7', RID, URL_7, nav)).toBe('cancelled');
		expect(writeText).not.toHaveBeenCalled();
		expect(shares()).toHaveLength(0);
	});

	it('copies the link when the share sheet is refused, and records the share once', async () => {
		const writeText = vi.fn(async () => {});
		const nav: ShareNavigator = {
			share: async () => Promise.reject(domError('NotAllowedError')),
			clipboard: { writeText }
		};
		expect(await sharePost('7', RID, URL_7, nav)).toBe('copied');
		expect(writeText).toHaveBeenCalledWith(URL_7);
		expect(shares()).toHaveLength(1);
	});

	it('records nothing when the link could not be copied, and asks for a copy by hand', async () => {
		const nav: ShareNavigator = {
			clipboard: { writeText: async () => Promise.reject(domError('NotAllowedError')) }
		};
		expect(await sharePost('7', RID, URL_7, nav)).toBe('manual');
		expect(await sharePost('7', RID, URL_7, {})).toBe('manual');
		expect(shares()).toHaveLength(0);
	});

	it('ignores a second tap while the share sheet is open, so the share is recorded once', async () => {
		let close!: () => void;
		const share = vi.fn(() => new Promise<void>((resolve) => (close = resolve)));
		const nav: ShareNavigator = { share };
		const first = sharePost('7', RID, URL_7, nav);
		expect(await sharePost('7', RID, URL_7, nav)).toBe('busy');
		close();
		expect(await first).toBe('shared');
		expect(share).toHaveBeenCalledTimes(1);
		expect(shares()).toHaveLength(1);
		// Once it closed, the next tap shares again.
		const again = sharePost('7', RID, URL_7, nav);
		close();
		expect(await again).toBe('shared');
		expect(shares()).toHaveLength(2);
	});

	it('does not wait for the record, and a record that fails changes nothing', async () => {
		vi.stubGlobal('fetch', () => Promise.reject(new TypeError('Failed to fetch')));
		const writeText = vi.fn(async () => {});
		await expect(sharePost('7', RID, URL_7, { clipboard: { writeText } })).resolves.toBe('copied');
	});
});
