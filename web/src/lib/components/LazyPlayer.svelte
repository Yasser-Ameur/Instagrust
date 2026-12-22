<script lang="ts">
	import type { Component, ComponentProps } from 'svelte';
	import { markStore } from '#lib/player/lazy.ts';
	import { PlayerLoad, playerPage, type PlayerPage } from '#lib/player/player_load.svelte.ts';
	import ThumbHashImage from './ThumbHashImage.svelte';
	import type VideoPlayer from './VideoPlayer.svelte';

	// The video player, loaded when a slide first needs one: until its code has arrived the slide
	// shows the video's poster at the same size, so nothing moves when the player takes its place.
	// Pages with no video never download the player or hls.js. When the code does not come
	// (offline, or a deploy replaced it), the poster stays and the slide says so with Try again;
	// the page around it goes on working.
	// Named one by one, not spread: a spread would add helpers to the runtime every page loads.
	type Props = ComponentProps<typeof VideoPlayer>;
	let {
		media,
		label,
		surface,
		active,
		hold,
		shown,
		controls,
		muted,
		loop,
		onended,
		onsoundrefused,
		onrefused,
		onstarted,
		onfailed
	}: Props = $props();

	const load = new PlayerLoad<Component<Props>>({
		importPlayer: () => import('./VideoPlayer.svelte') as Promise<{ default: Component<Props> }>,
		importAt: (url) => import(/* @vite-ignore */ url),
		online: () => navigator.onLine,
		fetch: (u, init) => fetch(u, init),
		timeout: () => AbortSignal.timeout(3000),
		marks: () => markStore(() => sessionStorage),
		reload: () => location.reload(),
		page: playerPage as PlayerPage<Component<Props>>
	});

	$effect(() => load.connect(window));

	const poster = $derived({
		thumbhash: media.thumbhash ?? '',
		width: media.width ?? media.poster?.width ?? 1,
		height: media.height ?? media.poster?.height ?? 1,
		renditions: media.poster ? [media.poster] : []
	});
</script>

{#if load.player}
	{@const Player = load.player}
	<Player
		{media}
		{label}
		{surface}
		{active}
		{hold}
		{shown}
		{controls}
		{muted}
		{loop}
		{onended}
		{onsoundrefused}
		{onrefused}
		{onstarted}
		{onfailed}
	/>
{:else}
	<!-- A slide out of view (shown false, a neighbouring reel) offers no Try again and holds no tab
	stop; it shows Try again once it comes on screen. -->
	<div class="still" inert={shown === false}>
		<ThumbHashImage image={poster} alt={label} fit="contain" />
		{#if load.failure && shown !== false}
			<div class="note" role="alert">
				<p>The video could not be played.</p>
				<button type="button" onclick={() => load.tryAgain()}>Try again</button>
			</div>
		{/if}
	</div>
{/if}

<style>
	.still {
		position: relative;
		inline-size: 100%;
		block-size: 100%;
		background: #000;
	}
	.note {
		position: absolute;
		inset-inline: var(--space-3);
		inset-block-start: var(--space-3);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--scrim);
		color: var(--on-scrim);
		text-align: center;
	}
	.note p {
		margin: 0 0 var(--space-2);
	}
	.note button {
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--on-scrim);
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--on-scrim);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
</style>
