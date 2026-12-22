import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { GET } from '../routes/manifest.webmanifest/+server.ts';
import { precacheList, strategy } from './sw/shell.ts';

// What a phone needs to install the app: a manifest with raster icons of 192 and 512 px and a
// maskable one, an apple-touch-icon and the apple meta tags for iOS, a theme colour per theme,
// and every icon in the offline cache so the installed app opens without a connection.

const ICONS = ['/icon-192.png', '/icon-512.png', '/icon-maskable-512.png', '/apple-touch-icon.png'];
const html = readFileSync(new URL('../app.html', import.meta.url), 'utf8');
const head = (pattern: RegExp) => pattern.exec(html)?.[0] ?? '';

describe('installing the app', () => {
	it('lists PNG icons of 192 and 512 px and a maskable one in the manifest', async () => {
		const manifest = await GET().json();
		const icons: { src: string; sizes: string; type: string; purpose: string }[] = manifest.icons;
		const png = (size: string, purpose: string) =>
			icons.find((i) => i.type === 'image/png' && i.sizes === size && i.purpose === purpose);
		expect(png('192x192', 'any')?.src).toBe('/icon-192.png');
		expect(png('512x512', 'any')?.src).toBe('/icon-512.png');
		expect(png('512x512', 'maskable')?.src).toBe('/icon-maskable-512.png');
		expect(manifest.display).toBe('standalone');
	});

	it('gives iOS a touch icon, a title and a status bar style', () => {
		expect(head(/<link rel="apple-touch-icon"[^>]*>/)).toContain(
			'href="%sveltekit.assets%/apple-touch-icon.png"'
		);
		expect(html).toMatch(/<meta name="apple-mobile-web-app-capable" content="yes" \/>/);
		expect(html).toMatch(/<meta name="mobile-web-app-capable" content="yes" \/>/);
		expect(html).toMatch(
			/<meta name="apple-mobile-web-app-status-bar-style" content="default" \/>/
		);
		// The title is the product name, which only the build knows, so the shell writes it.
		const shell = readFileSync(new URL('../routes/+layout.svelte', import.meta.url), 'utf8');
		expect(shell).toContain('<meta name="apple-mobile-web-app-title" content={name} />');
	});

	it('sets a theme colour for each theme in the page itself, before any script runs', () => {
		expect(html).toContain(
			'<meta name="theme-color" content="#ffffff" media="(prefers-color-scheme: light)" />'
		);
		expect(html).toContain(
			'<meta name="theme-color" content="#000000" media="(prefers-color-scheme: dark)" />'
		);
	});

	it('keeps every icon in the offline cache and serves it from there', () => {
		const list = precacheList([], ['/icon.svg', ...ICONS, '/photo.png']);
		for (const icon of ICONS) {
			expect(list).toContain(icon);
			expect(
				strategy(new URL(`https://a.example${icon}`), 'no-cors', 'https://a.example', new Set(list))
			).toBe('cache');
		}
		expect(list).not.toContain('/photo.png');
	});
});
