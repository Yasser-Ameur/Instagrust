import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { feedMessage, unavailableImage } from './messages.ts';

describe('a screen that could not reach the server', () => {
	afterEach(() => vi.unstubAllGlobals());
	const lost = new ApiFailure('unavailable', 0, 'the server could not be reached: Failed to fetch');

	it('says the device is offline when the browser says so', () => {
		vi.stubGlobal('navigator', { onLine: false });
		expect(feedMessage('feed', lost)).toBe('You are offline. Check your connection and try again.');
	});

	it('keeps the sentence of an unreachable server while the browser says online', () => {
		vi.stubGlobal('navigator', { onLine: true });
		expect(feedMessage('feed', lost)).toBe(
			'The server could not be reached. Check your connection and try again.'
		);
	});

	it('says what the server answered, offline or not, when it answered', () => {
		vi.stubGlobal('navigator', { onLine: false });
		const down = new ApiFailure('unavailable', 503, 'HTTP 503');
		expect(feedMessage('feed', down)).toBe(
			'The server could not be reached. Check your connection and try again.'
		);
	});
});

describe('an image that did not load', () => {
	it.each([
		['Photo', 'Photo unavailable', 'Photo unavailable'],
		['Photo 2 of 3', 'Photo unavailable', 'Photo 2 of 3 unavailable'],
		['Video', 'Video unavailable', 'Video unavailable'],
		['Video 1 of 2', 'Video unavailable', 'Video 1 of 2 unavailable'],
		['Sunset at the lake', 'Photo unavailable', 'Photo unavailable: Sunset at the lake']
	])('says so in words for %s', (alt, shown, label) => {
		expect(unavailableImage(alt)).toEqual({ shown, label });
	});

	it('names nothing for a decorative image', () => {
		expect(unavailableImage('')).toBeNull();
	});
});
