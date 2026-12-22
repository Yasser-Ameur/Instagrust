import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import type { ExportShown } from '#lib/account/export_watch.ts';

const { default: ExportPanel } = await import('./ExportPanel.svelte');

const html = (shown: ExportShown, failure = '', busy = false) =>
	render(ExportPanel, { props: { shown, failure, busy, onrequest: () => {} } }).body.replace(
		/<!--.*?-->/g,
		''
	);

const askButton = /<button[^>]*>\s*Ask for my data\s*<\/button>/;

describe('the export screen', () => {
	it('before any request says what is in the archive and offers the request', () => {
		const body = html({ kind: 'none' });
		expect(body).toMatch(askButton);
		expect(body).toContain('largest');
		expect(body).toContain('once every 24 hours');
		expect(body).not.toContain('7 days');
		expect(body).not.toContain('within 24 hours');
		expect(body).not.toMatch(/<a [^>]*download/);
	});

	it('while building shows the state in a live region and no request button', () => {
		const body = html({ kind: 'building' });
		expect(body).toMatch(/role="status"[^>]*>[\s\S]*being built/);
		expect(body).not.toMatch(askButton);
	});

	it('when ready links the server address itself, with the day it stops working', () => {
		const body = html({
			kind: 'ready',
			url: 'https://media.example.org/m/abc.tar',
			expiresAt: '2027-01-26T12:00:00Z'
		});
		expect(body).toMatch(
			/<a[^>]*href="https:\/\/media\.example\.org\/m\/abc\.tar"[^>]*>\s*Download your data\s*<\/a>/
		);
		expect(body).toContain('26 January 2027');
		expect(body).toContain('secret address');
		expect(body).not.toMatch(askButton);
		expect(body).not.toContain('blob:');
	});

	it('when failed, expired or gone, says so and lets the person ask again', () => {
		expect(html({ kind: 'failed' })).toContain('could not be built');
		expect(html({ kind: 'expired' })).toContain('has expired');
		expect(html({ kind: 'gone' })).toContain('is no longer there');
		for (const kind of ['failed', 'expired', 'gone'] as const) {
			expect(html({ kind })).toMatch(askButton);
		}
	});

	it('shows a refusal in an alert and disables the button while a request is sent', () => {
		expect(html({ kind: 'none' }, 'You already asked.')).toMatch(
			/role="alert"[^>]*>[\s\S]*You already asked\./
		);
		expect(html({ kind: 'none' }, '', true)).toMatch(
			/<button[^>]*disabled[^>]*>\s*Ask for my data/
		);
	});
});
