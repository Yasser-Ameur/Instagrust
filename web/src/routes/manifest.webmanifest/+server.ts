// The PWA manifest, written at build time so the product name comes from product.toml (ADR-1).
export const prerender = true;

export function GET(): Response {
	const manifest = {
		id: '/',
		name: __PRODUCT_NAME__,
		short_name: __PRODUCT_NAME__,
		start_url: '/',
		scope: '/',
		display: 'standalone',
		background_color: '#ffffff',
		theme_color: '#ffffff',
		// Raster icons first: launchers want PNGs of 192 and 512 px; the SVGs serve browsers that
		// take vector icons. The PNGs are drawn from the same mark by scripts/icons.mjs.
		icons: [
			{ src: '/icon-192.png', sizes: '192x192', type: 'image/png', purpose: 'any' },
			{ src: '/icon-512.png', sizes: '512x512', type: 'image/png', purpose: 'any' },
			{ src: '/icon-maskable-512.png', sizes: '512x512', type: 'image/png', purpose: 'maskable' },
			{ src: '/icon.svg', sizes: 'any', type: 'image/svg+xml', purpose: 'any' },
			{ src: '/icon-maskable.svg', sizes: 'any', type: 'image/svg+xml', purpose: 'maskable' }
		]
	};
	return new Response(JSON.stringify(manifest), {
		headers: { 'Content-Type': 'application/manifest+json' }
	});
}
