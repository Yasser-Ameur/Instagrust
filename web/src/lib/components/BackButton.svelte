<script lang="ts">
	import { resolve } from '$app/paths';
	import { canGoBack } from '#lib/feed/history.ts';
	import NavIcon from './NavIcon.svelte';

	// The chevron that goes back: in history when the previous entry is in the app, else to
	// `parent`, the screen's logical parent (home by default). A link, so it also works with a
	// modifier key or in a new tab. The icon is 24 px and the target 44.
	let { parent = '' }: { parent?: string } = $props();

	function onclick(event: MouseEvent): void {
		if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
			return;
		if (!canGoBack()) return;
		event.preventDefault();
		history.back();
	}
</script>

<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- parent is an app path built by the caller -->
<a class="back" href={parent || resolve('/(app)')} {onclick}>
	<NavIcon name="back" />
	<span class="visually-hidden">Back</span>
</a>

<style>
	.back {
		display: inline-grid;
		place-items: center;
		flex: none;
		inline-size: var(--touch);
		block-size: var(--touch);
		color: var(--text);
		border-radius: var(--radius-sm);
	}
	/* The chevron points where back is: to the right in a right to left page. */
	.back:dir(rtl) :global(.icon) {
		transform: scaleX(-1);
	}
	@media (hover: hover) {
		.back:hover {
			background: var(--placeholder);
		}
	}
</style>
