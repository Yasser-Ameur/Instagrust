// The sign in page says a session ended only for the sign in link the app builds when a call of a
// signed in tab was refused: ended=1. A plain visit, any other value and a sign out show nothing,
// and the return path still reaches the same place.
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';

const here = vi.hoisted(() => ({ url: new URL('http://localhost/login') }));
vi.mock('$app/state', () => ({
	page: {
		params: {},
		status: 200,
		get url() {
			return here.url;
		}
	}
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

const { default: Page } = await import('./+page.svelte');

const SENTENCE = 'Your session ended. Sign in again to continue.';

function html(search: string): string {
	here.url = new URL(`http://localhost/login${search}`);
	return render(Page, { props: {} }).body.replace(/<!--.*?-->/g, '');
}

describe('the sign in page after a session ended', () => {
	it('shows the sentence, as a status and not as an error, for ended=1', () => {
		const body = html('?next=%2Fu%2Fada&ended=1');
		expect(body).toContain(SENTENCE);
		const tag = body.match(/<[a-z]+[^>]*>\s*Your session ended/)?.[0] ?? '';
		expect(tag).toContain('role="status"');
		expect(tag).not.toContain('role="alert"');
		expect(html('?ended=1')).toContain(SENTENCE);
	});

	it('shows nothing for a plain visit, another value, or the return path alone', () => {
		for (const search of [
			'',
			'?next=%2Fu%2Fada',
			'?ended=2',
			'?ended=',
			'?ended=true',
			'?ended=1x',
			'?ended=1&ended=2',
			'?ended=2&ended=1',
			'?ended=1&ended=1'
		]) {
			expect(html(search), search).not.toContain('session ended');
		}
	});
});
