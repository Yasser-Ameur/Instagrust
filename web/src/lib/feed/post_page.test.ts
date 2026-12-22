// What the post page shows, with the page's own load and watch (post_page.svelte.ts, DESIGN 6.5).
import { afterAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PostView } from '#lib/api/types.ts';

// Every GET the page sends, in order, each answered when the test says so.
const asked: { path: string; answer: (p: PostView) => void; fail: (e: unknown) => void }[] = [];

vi.mock('#lib/api/client.ts', async (actual) => ({
	...(await actual<typeof import('#lib/api/client.ts')>()),
	api: (_method: string, path: string) =>
		new Promise<PostView>((answer, fail) => void asked.push({ path, answer, fail }))
}));

const { ApiFailure } = await import('#lib/api/client.ts');
const { medium, post } = await import('./test-support.ts');
const { POLL_FIRST_MS } = await import('./unpublished.ts');
const { PostPage } = await import('./post_page.svelte.ts');

// The watch reads the page's visibility and the connection from the browser.
vi.stubGlobal('document', {
	visibilityState: 'visible',
	addEventListener() {},
	removeEventListener() {}
});
vi.stubGlobal('window', { addEventListener() {}, removeEventListener() {} });
vi.stubGlobal('navigator', { onLine: true });
vi.useFakeTimers();
afterAll(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const processing = (id: string): PostView => ({
	...post(id),
	state: 'processing',
	published_at: null,
	media: [medium('processing')]
});
const published = (id: string): PostView => ({ ...post(id), media: [medium('ready')] });

const settle = async () => {
	for (let i = 0; i < 10; i++) await Promise.resolve();
};

beforeEach(() => {
	asked.length = 0;
});

describe('the post page', () => {
	it('asks for a processing post again and shows it once published, in the frame it showed', async () => {
		const view = new PostPage();
		const loaded = view.load('7');
		await settle();
		asked[0].answer(processing('7'));
		expect(await loaded).toBe(true);
		expect(view.kept).toBe(1);
		await vi.advanceTimersByTimeAsync(POLL_FIRST_MS);
		expect(asked.map((a) => a.path)).toEqual(['/posts/7', '/posts/7']);
		asked[1].answer(published('7'));
		await settle();
		expect(view.post?.state).toBe('published');
		// The frame keeps the square it showed while processing, though the photo is 4:5.
		expect(view.kept).toBe(1);
		view.stop();
	});

	it('asks nothing more once stopped', async () => {
		const view = new PostPage();
		const loaded = view.load('7');
		await settle();
		asked[0].answer(processing('7'));
		await loaded;
		view.stop();
		await vi.advanceTimersByTimeAsync(60_000);
		expect(asked).toHaveLength(1);
	});

	it('changes nothing for an answer that comes after the page moved to another post', async () => {
		const view = new PostPage();
		const first = view.load('7');
		await settle();
		const second = view.load('8');
		await settle();
		asked[1].answer(published('8'));
		expect(await second).toBe(true);
		asked[0].answer(processing('7'));
		expect(await first).toBe(false);
		expect(view.post?.id).toBe('8');
		expect(view.kept).toBeUndefined();
		// No watch started for the post the page left.
		await vi.advanceTimersByTimeAsync(60_000);
		expect(asked).toHaveLength(2);
	});

	// The watch's ask for 7 settles after the page moved to 8: it was stopped, so it changes nothing.
	for (const [late, settleLate] of [
		['a 404', (a: (typeof asked)[number]) => a.fail(new ApiFailure('not_found', 404, 'x'))],
		['the published post', (a: (typeof asked)[number]) => a.answer(published('7'))]
	] as const) {
		it(`changes nothing for ${late} the watch hears after the page moved to another post`, async () => {
			const view = new PostPage();
			const first = view.load('7');
			await settle();
			asked[0].answer(processing('7'));
			await first;
			await vi.advanceTimersByTimeAsync(POLL_FIRST_MS);
			expect(asked.map((a) => a.path)).toEqual(['/posts/7', '/posts/7']);
			const second = view.load('8');
			await settle();
			settleLate(asked[1]);
			await settle();
			// Nothing of 7 shows while 8 is on its way.
			expect(view.post).toBeNull();
			expect(view.notFound).toBe(false);
			asked[2].answer(published('8'));
			expect(await second).toBe(true);
			expect(view.notFound).toBe(false);
			expect(view.post?.id).toBe('8');
			view.stop();
		});
	}

	it('shows the neutral page when the watch hears the post is gone', async () => {
		const view = new PostPage();
		const loaded = view.load('7');
		await settle();
		asked[0].answer(processing('7'));
		await loaded;
		await vi.advanceTimersByTimeAsync(POLL_FIRST_MS);
		asked[1].fail(new ApiFailure('not_found', 404, 'x'));
		await settle();
		expect(view.post).toBeNull();
		expect(view.notFound).toBe(true);
		view.stop();
	});

	it('shows no failure for a post the page left before its ask failed', async () => {
		const view = new PostPage();
		const first = view.load('7');
		await settle();
		const second = view.load('8');
		await settle();
		asked[0].fail(new ApiFailure('internal', 500, 'x'));
		await settle();
		expect(view.failure).toBeNull();
		asked[1].answer(published('8'));
		expect(await second).toBe(true);
		expect(view.failure).toBeNull();
		expect(view.post?.id).toBe('8');
		expect(await first).toBe(false);
	});
});
