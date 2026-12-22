<script lang="ts">
	import PageBar from './PageBar.svelte';

	// The bar of the settings screens: back to `parent` and the screen's title. The screen's own
	// h1 stays in the page for assistive technology, unseen, since the bar shows the same words.
	let { parent, title }: { parent?: string; title: string } = $props();
</script>

<div class="settings-bar">
	<PageBar back={parent ?? ''} {title} />
</div>

<style>
	.settings-bar {
		display: contents;
	}
	:global(main:has(.settings-bar) h1) {
		position: absolute;
		inline-size: 1px;
		block-size: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
</style>
