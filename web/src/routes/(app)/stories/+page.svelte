<script lang="ts">
	import StoryTray from '#lib/components/StoryTray.svelte';

	// The stories of the followed users, as a tray; each opens the story viewer.
</script>

<svelte:head>
	<title>Stories · {__PRODUCT_NAME__}</title>
</svelte:head>

<h1>Stories</h1>
<StoryTray />

<style>
	h1 {
		margin: 0 var(--gutter) var(--space-3);
		font-size: var(--text-lg);
	}
</style>
