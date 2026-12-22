import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import Footer from './Footer.svelte';
import type { Meta } from '#lib/api/types.ts';

// A successful answer is kept for the life of the app: each test loads the module anew.
let loadMeta: typeof import('#lib/meta.ts').loadMeta;
beforeEach(async () => {
	vi.resetModules();
	({ loadMeta } = await import('#lib/meta.ts'));
});

const meta: Meta = {
	product_name: 'Example',
	source_url: 'https://code.example.org/snd/tree/v1.2.3',
	licence: 'AGPL-3.0',
	terms_version: 1,
	min_age: 13,
	signup_mode: 'open',
	chat_enabled: true,
	video_enabled: true,
	ranked_enabled: true,
	instants_archive_days: 365,
	public_media_prefix: '/m/'
};

afterEach(() => {
	vi.unstubAllGlobals();
});

describe('footer source link', () => {
	it('links the source_url that /meta reports', () => {
		const { body } = render(Footer, { props: { meta } });
		expect(body).toContain('href="https://code.example.org/snd/tree/v1.2.3"');
		expect(body).toContain('AGPL-3.0');
		expect(body).toMatch(/<footer[\s>]/);
	});

	it('says the project is not affiliated with Instagram or Meta, exactly', () => {
		const { body } = render(Footer, { props: { meta } });
		expect(body).toContain(
			`${__PRODUCT_NAME__} is an independent open source project, not affiliated with, endorsed by or sponsored by Instagram or Meta Platforms, Inc.`
		);
	});

	it('falls back to the build time source URL when /meta did not answer', () => {
		const { body } = render(Footer, {
			props: { meta: null, fallbackUrl: 'https://code.example.org/snd' }
		});
		expect(body).toContain('href="https://code.example.org/snd"');
	});

	it('refuses a source_url that is not http or https', () => {
		const { body } = render(Footer, {
			props: {
				meta: { ...meta, source_url: 'javascript:alert(1)' },
				fallbackUrl: 'https://code.example.org/snd'
			}
		});
		expect(body).not.toContain('javascript:');
		expect(body).toContain('href="https://code.example.org/snd"');
	});

	it('says the link is missing when neither URL is known', () => {
		const { body } = render(Footer, { props: { meta: null, fallbackUrl: '', links: [] } });
		expect(body).not.toContain('<a');
		expect(body).toContain('AGPL-3.0');
		expect(body.toLowerCase()).toContain('source');
	});

	it('renders the footer links list', () => {
		const { body } = render(Footer, {
			props: { meta, links: [{ href: '/legal/terms', label: 'Terms' }] }
		});
		expect(body).toContain('href="/legal/terms"');
		expect(body).toContain('Terms');
	});

	it('reads the meta from GET /api/v1/meta', async () => {
		const urls: string[] = [];
		vi.stubGlobal('fetch', async (url: string) => {
			urls.push(url);
			return new Response(JSON.stringify(meta), {
				status: 200,
				headers: { 'Content-Type': 'application/json' }
			});
		});
		await expect(loadMeta()).resolves.toEqual(meta);
		expect(urls).toEqual(['/api/v1/meta']);
	});

	it('answers null when the server is unreachable', async () => {
		vi.stubGlobal('fetch', async () => {
			throw new TypeError('Failed to fetch');
		});
		await expect(loadMeta()).resolves.toBeNull();
	});
});
