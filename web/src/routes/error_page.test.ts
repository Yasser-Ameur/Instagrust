// The error page rendered with its real code: a page whose file a deploy replaced, opened by the
// reader, is loaded afresh and shows nothing meanwhile; opened any other way, the page shows.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';

const at = 'http://127.0.0.1/reels';
const here = { status: 500, error: { message: 'Internal Error' }, url: new URL(at) };
const navigation = { type: 'link' };

vi.mock('$app/state', () => ({ page: here }));
// The navigation that showed the page ends as the page starts.
vi.mock('$app/navigation', () => ({
	afterNavigate: (callback: (n: { type: string }) => void) => callback(navigation)
}));
vi.mock('$app/paths', () => ({ resolve: (p: string) => (p === '/(app)' ? '/' : p) }));

const { offlinePageError, reloadsAfterDeploy, PAGE_NOT_OFFLINE } =
	await import('#lib/offline_page.ts');
const { default: ErrorPage } = await import('./+error.svelte');

const assign = vi.fn();
vi.stubGlobal('location', { assign });
vi.stubGlobal('navigator', { onLine: true });

async function markGone(): Promise<void> {
	const file = 'http://127.0.0.1/_app/immutable/nodes/8.later.abc.js';
	await offlinePageError(
		{
			kind: 'unknown',
			error: new TypeError(`Failed to fetch dynamically imported module: ${file}`)
		},
		{
			online: () => true,
			fetch: () => Promise.resolve(new Response('', { status: 404 })),
			timeout: () => new AbortController().signal,
			log: () => undefined,
			target: at
		}
	);
}

beforeEach(() => {
	assign.mockClear();
	void reloadsAfterDeploy(at, 'link', true);
});

describe('the error page after a deploy', () => {
	it('loads its address afresh for a click, and shows nothing meanwhile', async () => {
		await markGone();
		navigation.type = 'link';
		const html = render(ErrorPage).body;
		expect(assign).toHaveBeenCalledWith(at);
		expect(html).not.toContain('Something went wrong');
	});

	it('never loads afresh offline: it says so, and loads once the connection comes back', async () => {
		await markGone();
		navigation.type = 'link';
		const heard: Record<string, () => void> = {};
		vi.stubGlobal('navigator', { onLine: false });
		vi.stubGlobal('addEventListener', (type: string, listener: () => void) => {
			heard[type] = listener;
		});
		here.error.message = PAGE_NOT_OFFLINE;
		try {
			const html = render(ErrorPage).body;
			expect(assign).not.toHaveBeenCalled();
			expect(html).toContain('You are offline');
			vi.stubGlobal('navigator', { onLine: true });
			heard.online?.();
			expect(assign).toHaveBeenCalledExactlyOnceWith(at);
		} finally {
			here.error.message = 'Internal Error';
			vi.stubGlobal('navigator', { onLine: true });
		}
	});

	it('shows itself and loads nothing for a navigation the code started', async () => {
		await markGone();
		navigation.type = 'goto';
		const html = render(ErrorPage).body;
		expect(assign).not.toHaveBeenCalled();
		expect(html).toContain('Something went wrong');
	});
});
