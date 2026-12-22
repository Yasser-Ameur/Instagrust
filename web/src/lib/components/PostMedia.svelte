<script lang="ts" module>
	import type { MediaView as Media } from '#lib/api/types.ts';

	// The frame takes the first slide's shape, kept between 4:5 portrait and 1.91:1 landscape so
	// one post never fills the whole screen or shrinks to a strip; a slide without its size yet
	// (processing) is square.
	export function frameRatio(media: Media[]): number {
		const first = media[0];
		if (!first?.width || !first.height) return 1;
		return Math.min(1.91, Math.max(0.8, first.width / first.height));
	}
</script>

<script lang="ts">
	import type { ImageRef, MediaView } from '#lib/api/types.ts';
	import { mediaFailureMessage } from '#lib/media/failure_words.ts';
	import NavIcon from './NavIcon.svelte';
	import ThumbHashImage from './ThumbHashImage.svelte';
	import LazyPlayer from './LazyPlayer.svelte';

	// The media of a post, one slide each: a photo, a video with its player (its poster alone when
	// it has no stream), or the media state in words while it is processing or after it failed
	// (PRD section 6). requestId and position identify
	// the feed slot, for the view events of the player. priority marks the page's first post: its
	// first image loads at once with high priority, every other image lazily. keepRatio, when set,
	// is the frame's shape instead of the first slide's, and the photos are contained in it: the
	// post page keeps the shape it showed while the post was processing, so the photo arriving
	// moves nothing.

	type Props = {
		media: MediaView[];
		requestId?: string;
		position?: number;
		priority?: boolean;
		keepRatio?: number;
	};

	let { media, priority = false, keepRatio }: Props = $props();

	type Slide =
		| { kind: 'image'; image: ImageRef; video: boolean }
		| { kind: 'player'; media: MediaView }
		| { kind: 'status'; text: string };

	function ref(m: MediaView, renditions: ImageRef['renditions']): ImageRef {
		return {
			thumbhash: m.thumbhash ?? '',
			width: m.width ?? renditions[0]?.width ?? 1,
			height: m.height ?? renditions[0]?.height ?? 1,
			renditions
		};
	}

	function slideOf(m: MediaView): Slide {
		const noun = m.kind === 'image' ? 'photo' : 'video';
		// The words of the author's failed tiles (failure_words.ts).
		if (m.state === 'failed') {
			return { kind: 'status', text: mediaFailureMessage(m.failure ?? 'internal', m.kind) };
		}
		if (m.state !== 'ready') return { kind: 'status', text: `This ${noun} is still processing.` };
		if (m.kind === 'image' && m.renditions.length > 0) {
			return { kind: 'image', image: ref(m, m.renditions), video: false };
		}
		if (m.kind === 'video' && m.hls) return { kind: 'player', media: m };
		if (m.kind === 'video' && m.poster) {
			return { kind: 'image', image: ref(m, [m.poster]), video: true };
		}
		return { kind: 'status', text: `This ${noun} cannot be shown here.` };
	}

	const slides = $derived(media.map(slideOf));
	const allPhotos = $derived(media.every((m) => m.kind === 'image'));
	const noun = $derived(allPhotos ? 'Photo' : 'Item');

	const ratio = $derived(keepRatio ?? frameRatio(media));

	let strip: HTMLDivElement | undefined = $state();
	let current = $state(0);

	function onScroll() {
		if (!strip || strip.clientWidth === 0) return;
		current = Math.round(Math.abs(strip.scrollLeft) / strip.clientWidth);
	}

	function go(delta: number) {
		if (!strip) return;
		const target = Math.min(slides.length - 1, Math.max(0, current + delta));
		const rtl = getComputedStyle(strip).direction === 'rtl';
		const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
		strip.scrollTo({
			left: (rtl ? -1 : 1) * target * strip.clientWidth,
			behavior: reduce ? 'auto' : 'smooth'
		});
	}
</script>

{#snippet slide(s: Slide, i: number)}
	{#if s.kind === 'player'}
		<div class="slide" data-media-video="">
			<LazyPlayer
				media={s.media}
				label={slides.length > 1 ? `Video ${i + 1} of ${slides.length}` : 'Video'}
			/>
		</div>
	{:else if s.kind === 'image'}
		<div
			class="slide"
			data-media-image={s.video ? undefined : ''}
			data-media-video={s.video ? '' : undefined}
		>
			<ThumbHashImage
				image={s.image}
				alt={slides.length > 1
					? `${s.video ? 'Video' : 'Photo'} ${i + 1} of ${slides.length}`
					: s.video
						? 'Video'
						: 'Photo'}
				sizes="(min-width: 768px) 470px, 100vw"
				eager={priority && i === 0}
				fit={keepRatio === undefined ? 'cover' : 'contain'}
			/>
		</div>
	{:else}
		<!-- New words are a new element: words changed in place (still processing, then why it
		     failed) would move their own start, a layout shift. -->
		{#key s.text}
			<div class="slide status"><p>{s.text}</p></div>
		{/key}
	{/if}
{/snippet}

{#if slides.length === 1}
	<div class="frame" style:--ratio={ratio}>
		{@render slide(slides[0], 0)}
	</div>
{:else if slides.length > 1}
	<div class="frame" style:--ratio={ratio}>
		<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
		<!-- A scrollable region takes focus so keyboard users can scroll it with the arrow keys. -->
		<div
			class="strip"
			role="region"
			aria-label={allPhotos ? 'Photos' : 'Media'}
			tabindex="0"
			bind:this={strip}
			onscroll={onScroll}
		>
			{#each slides as s, i (i)}
				{@render slide(s, i)}
			{/each}
		</div>
		<button
			class="nav prev"
			type="button"
			aria-label="Previous {noun.toLowerCase()}"
			disabled={current === 0}
			onclick={() => go(-1)}
		>
			<NavIcon name="back" size={16} />
		</button>
		<button
			class="nav next"
			type="button"
			aria-label="Next {noun.toLowerCase()}"
			disabled={current >= slides.length - 1}
			onclick={() => go(1)}
		>
			<NavIcon name="chevron" size={16} />
		</button>
		<p class="count" aria-live="polite">
			<span aria-hidden="true">{current + 1}/{slides.length}</span>
			<span class="visually-hidden">{noun} {current + 1} of {slides.length}</span>
		</p>
		<!-- The dots say where in the set the photo is; the count above says it in words. -->
		<span class="dots" aria-hidden="true">
			{#each slides as _, i (i)}<span class:on={i === current}></span>{/each}
		</span>
	</div>
{/if}

<style>
	/* Never taller than the screen less the app chrome: on a short screen (a phone turned) the frame
	   narrows, centred, keeping its shape, so the photo shows whole as it does on a portrait screen.
	   Its size is set before anything loads. */
	.frame {
		position: relative;
		width: 100%;
		max-inline-size: calc((100vh - var(--chrome-block)) * var(--ratio));
		max-inline-size: calc((100dvh - var(--chrome-block)) * var(--ratio));
		margin-inline: auto;
		aspect-ratio: var(--ratio);
		background: var(--placeholder);
		border-radius: var(--radius-media);
		overflow: hidden;
	}
	.strip {
		display: flex;
		height: 100%;
		overflow-x: auto;
		/* A swipe past the last photo stays in the strip instead of going back in history. */
		overscroll-behavior-x: contain;
		scroll-snap-type: x mandatory;
		scrollbar-width: none;
	}
	.slide {
		flex: 0 0 100%;
		width: 100%;
		height: 100%;
		scroll-snap-align: start;
	}
	.status {
		display: grid;
		place-items: center;
		padding: var(--space-5);
		color: var(--text-muted);
		text-align: center;
	}
	.status p {
		margin: 0;
		max-width: 28rem;
	}
	.nav {
		position: absolute;
		inset-block-start: 50%;
		translate: 0 -50%;
		display: grid;
		place-items: center;
		width: 30px;
		height: 30px;
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: rgb(255 255 255 / 0.85);
		color: #111111;
		cursor: pointer;
	}
	/* The circle is 30 px; the hit area is 44. */
	.nav::after {
		content: '';
		position: absolute;
		inset: -7px;
	}
	.nav:disabled {
		display: none;
	}
	/* A touch screen swipes; the arrows are for a pointer and the keyboard. */
	@media (hover: none) {
		.nav {
			display: none;
		}
	}
	.dots {
		position: absolute;
		inset-block-end: var(--space-2);
		inset-inline: 0;
		display: flex;
		justify-content: center;
		gap: 4px;
		pointer-events: none;
	}
	.dots span {
		inline-size: 6px;
		block-size: 6px;
		border-radius: 50%;
		background: var(--on-scrim);
		opacity: 0.5;
		box-shadow: 0 0 2px rgb(0 0 0 / 0.5);
	}
	.dots span.on {
		opacity: 1;
	}
	.frame:dir(rtl) .nav :global(.icon) {
		scale: -1 1;
	}
	.prev {
		inset-inline-start: var(--space-2);
	}
	.next {
		inset-inline-end: var(--space-2);
	}
	.count {
		position: absolute;
		inset-block-start: var(--space-3);
		inset-inline-end: var(--space-3);
		margin: 0;
		padding: 4px 8px;
		border-radius: 999px;
		background: var(--scrim);
		color: var(--on-scrim);
		font-size: 0.75rem;
		font-weight: 600;
		line-height: 1;
	}
</style>
