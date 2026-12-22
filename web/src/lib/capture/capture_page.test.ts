// The capture page as rendered: the kinds, the file picker that is always the way forward, the
// caption and a Share that waits for the upload.
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import CapturePage from '../../routes/(app)/new/capture/+page.svelte';
import { CameraSession } from './camera_session.ts';

describe('capture page', () => {
	const html = render(CapturePage, { props: {} }).body;

	it('offers the four kinds as one labelled group of radio buttons', () => {
		expect(html).toMatch(/<fieldset[^>]*class="kinds/);
		expect(html).toMatch(/<legend[^>]*>What to post<\/legend>/);
		for (const v of ['photo', 'video', 'reel', 'story'])
			expect(html).toMatch(new RegExp(`<input[^>]*type="radio"[^>]*value="${v}"`));
	});

	it('keeps a labelled file picker for the kind, with no forced capture', () => {
		const input = /<input[^>]*id="capture-file"[^>]*>/.exec(html)?.[0] ?? '';
		expect(input).toContain('type="file"');
		expect(input).toContain('accept="video/mp4,video/quicktime,video/webm"');
		expect(input).not.toMatch(/\scapture[=\s>]/);
		expect(html).toMatch(/<label[^>]*for="capture-file"[^>]*>Choose a video<\/label>/);
	});

	it('names no video length where none is published, never a typed one', () => {
		expect(html).not.toContain('Videos can be up to');
		expect(html).not.toContain('a minute long');
	});

	it('offers the camera with a button, never asking for it before a tap', () => {
		expect(html).toMatch(/<button[^>]*>\s*Use the camera\s*<\/button>/);
		expect(html).not.toContain('<video');
	});

	it('has a labelled caption with its count, and Share disabled until an upload', () => {
		expect(html).toMatch(/<label[^>]*for="capture-caption"/);
		expect(/<textarea[^>]*id="capture-caption"[^>]*>/.exec(html)?.[0]).toContain('dir="auto"');
		expect(html).toMatch(/<button[^>]*type="submit"[^>]*disabled/);
		expect(html).toMatch(/role="status"/);
		expect(html).toMatch(/id="capture-alert"[^>]*role="alert"|role="alert"[^>]*id="capture-alert"/);
	});
});

describe('capture page leaving', () => {
	it('lets the camera go when the page goes, so no track keeps running after a leave', () => {
		// The server render runs the page's teardown at its end, as leaving the page does.
		const destroy = vi.spyOn(CameraSession.prototype, 'destroy');
		void render(CapturePage, { props: {} }).body;
		expect(destroy).toHaveBeenCalledTimes(1);
		destroy.mockRestore();
	});
});
