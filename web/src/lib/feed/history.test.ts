import { describe, expect, it } from 'vitest';
import { canGoBack, trackNavigation } from './history.ts';

describe('in app back: whether history stays in the app', () => {
	it('has nothing behind the first page the app opened on', () => {
		trackNavigation({ type: 'enter', from: null });
		expect(canGoBack()).toBe(false);
	});

	it('goes back in history after a link inside the app, and not past where it began', () => {
		trackNavigation({ type: 'enter', from: null });
		trackNavigation({ type: 'link', from: {} });
		trackNavigation({ type: 'link', from: {} });
		expect(canGoBack()).toBe(true);
		trackNavigation({ type: 'popstate', from: {}, delta: -1 });
		expect(canGoBack()).toBe(true);
		trackNavigation({ type: 'popstate', from: {}, delta: -1 });
		expect(canGoBack()).toBe(false);
	});

	it('counts a forward step as an entry behind again', () => {
		trackNavigation({ type: 'enter', from: null });
		trackNavigation({ type: 'popstate', from: {}, delta: 1 });
		expect(canGoBack()).toBe(true);
	});
});
