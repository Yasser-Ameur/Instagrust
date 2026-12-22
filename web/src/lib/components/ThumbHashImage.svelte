<script lang="ts">
	import { untrack } from 'svelte';
	import type { ImageRef } from '#lib/api/types.ts';
	import { unavailableImage } from '#lib/feed/messages.ts';
	import {
		cachedPlaceholder,
		decodePlaceholder,
		type Placeholder,
		requestPlaceholder,
		whenNear,
		whenPainted
	} from './placeholder.ts';

	// eager marks the page's first image: it loads at once with high priority and its placeholder
	// is decoded straight away. Every other image loads lazily and gets its placeholder decoded in
	// idle time once it comes within a screen of the viewport. fit 'contain' shows the whole image
	// in a box of another shape, centred over its placeholder.
	type Props = {
		image: ImageRef;
		alt: string;
		sizes?: string;
		eager?: boolean;
		fit?: 'cover' | 'contain';
	};

	let { image, alt, sizes = '100vw', eager = false, fit = 'cover' }: Props = $props();

	// Set once, when the elements mount: read only by the effect below, never by the markup.
	let box: HTMLElement | undefined;
	let canvas: HTMLCanvasElement | undefined;
	// A placeholder decoded before, by this image or another with the same hash, has its size in
	// the first render.
	const first = untrack(() => cachedPlaceholder(image.thumbhash) ?? null);

	// The decoded pixels are drawn on the canvas at their own size, which CSS scales to cover. They
	// are drawn straight from the decoder's answer, not through the page's state: a state change
	// per image, its update and a block for the canvas were a large part of what scrolling
	// allocated.
	function draw(ph: Placeholder | null): void {
		if (!canvas) return;
		if (!ph) {
			if (canvas.width > 0) canvas.width = 0;
			return;
		}
		whenPainted(() => {
			if (!canvas) return;
			canvas.width = ph.w;
			canvas.height = ph.h;
			canvas.getContext('2d')?.putImageData(new ImageData(ph.rgba, ph.w, ph.h), 0, 0);
		});
	}

	$effect(() => {
		const hash = image.thumbhash;
		const hit = cachedPlaceholder(hash);
		if (hit !== undefined || eager) {
			draw(hit === undefined ? decodePlaceholder(hash) : hit);
			return;
		}
		draw(null);
		if (!box) return;
		let cancel = () => {};
		const stop = whenNear(box, () => {
			cancel = requestPlaceholder(hash, draw);
		});
		return () => {
			stop();
			cancel();
		};
	});

	const ordered = $derived([...image.renditions].sort((a, b) => a.width - b.width));
	const srcset = $derived(ordered.map((r) => `${r.url} ${r.width}w`).join(', '));
	const largest = $derived(ordered.at(-1));

	// An image that fails to load is replaced by a note in words over the placeholder, carrying
	// the image's text alternative, instead of the browser's broken image icon.
	let failed = $state(false);
	// The photo fades in over its placeholder once it has loaded; one already loaded shows at once.
	let loaded = $state(false);
	let img: HTMLImageElement | undefined = $state();
	$effect(() => {
		if (img?.complete && img.naturalWidth > 0) loaded = true;
	});
	const unavailable = $derived(unavailableImage(alt));
</script>

<span
	class="thumb"
	data-thumbhash-placeholder
	data-fit={fit === 'contain' ? 'contain' : undefined}
	bind:this={box}
>
	<canvas width={first?.w ?? 0} height={first?.h ?? 0} aria-hidden="true" bind:this={canvas}
	></canvas>
	{#if largest && !failed}
		<img
			bind:this={img}
			class:loaded
			onload={() => (loaded = true)}
			src={largest.url}
			{srcset}
			{sizes}
			{alt}
			width={image.width}
			height={image.height}
			loading={eager ? 'eager' : 'lazy'}
			fetchpriority={eager ? 'high' : undefined}
			decoding="async"
			onerror={() => (failed = true)}
		/>
	{:else if failed && unavailable}
		<span class="failed" role="img" aria-label={unavailable.label}>
			<span aria-hidden="true">{unavailable.shown}</span>
		</span>
	{/if}
</span>

<style>
	.thumb {
		position: relative;
		display: block;
		width: 100%;
		height: 100%;
		background-color: var(--placeholder);
	}
	canvas {
		position: absolute;
		inset: 0;
		display: block;
		width: 100%;
		height: 100%;
		object-fit: cover;
	}
	img {
		position: relative;
		display: block;
		width: 100%;
		height: 100%;
		object-fit: cover;
		opacity: 0;
	}
	img.loaded {
		opacity: 1;
	}
	@media (prefers-reduced-motion: no-preference) {
		img {
			transition: opacity var(--dur-sheet) var(--ease);
		}
	}
	[data-fit='contain'] img {
		object-fit: contain;
	}
	.failed {
		position: relative;
		display: grid;
		place-items: center;
		width: 100%;
		height: 100%;
		padding: var(--space-2);
		background: var(--scrim);
		color: var(--on-scrim);
		font-size: var(--text-sm);
		font-weight: 600;
		text-align: center;
	}
</style>
