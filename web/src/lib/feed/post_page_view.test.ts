// The post page rendered with the page's real markup over a stand-in for its state: what it hands
// the card, and that leaving it stops the watch.
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';

const stopped: unknown[] = [];

vi.mock('$app/state', () => ({
	page: { params: { id: '7' }, url: new URL('http://localhost/p/7') }
}));

vi.mock('#lib/feed/post_page.svelte.ts', async () => {
	const { medium, post } = await import('./test-support.ts');
	return {
		PostPage: class {
			// Published while the page showed it processing: a 4:5 photo in the square first shown.
			post = { ...post('7'), media: [medium('ready')] };
			notFound = false;
			failure = null;
			kept = 1;
			load = async () => true;
			stop() {
				stopped.push(this);
			}
		}
	};
});

const { default: PostPageView } = await import('../../routes/(app)/p/[id]/+page.svelte');

describe('the post page', () => {
	it('shows a photo that came while it watched in the frame it showed, whole', () => {
		const html = render(PostPageView, { props: {} }).body;
		expect(html).toMatch(/--ratio: 1;/);
		expect(html).toContain('data-fit="contain"');
	});

	it('stops its watch when it is left', () => {
		stopped.length = 0;
		// The server render runs, and ends, when its body is read.
		void render(PostPageView, { props: {} }).body;
		expect(stopped).toHaveLength(1);
	});
});
