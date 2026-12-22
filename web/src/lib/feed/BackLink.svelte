<script lang="ts">
	import { resolve } from '$app/paths';
	import { canGoBack } from './history.ts';

	// The in app back control of a deep screen: back in history when the previous entry is in the
	// app, otherwise to `parent`, the screen's logical parent (home by default). A link, so it also
	// works with a modifier key or opened in a new tab.
	let { parent = resolve('/(app)') }: { parent?: string } = $props();

	function onclick(event: MouseEvent): void {
		if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
			return;
		if (!canGoBack()) return;
		event.preventDefault();
		history.back();
	}
</script>

<div class="back-row">
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- parent is an app path built by the caller -->
	<a class="back" href={parent} {onclick}>
		<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M15 5l-7 7 7 7" /></svg>
		<span>Back</span>
	</a>
</div>

<style>
	/* The row takes the band between the header and the page's first content. */
	.back-row {
		margin-block-start: calc(-1 * var(--space-5));
		padding: var(--space-1) var(--space-2);
	}
	.back {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-3) 0 var(--space-2);
		color: var(--text);
		font-weight: 600;
		text-decoration: none;
		border-radius: var(--radius-sm);
	}
	svg {
		width: 20px;
		height: 20px;
		fill: none;
		stroke: currentColor;
		stroke-width: 2;
		stroke-linecap: round;
		stroke-linejoin: round;
	}
	/* The arrow points where back is: to the right in a right to left page. */
	.back:dir(rtl) svg {
		transform: scaleX(-1);
	}
	@media (hover: hover) {
		.back:hover {
			background: var(--placeholder);
		}
	}
</style>
