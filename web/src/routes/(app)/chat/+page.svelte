<script lang="ts">
	import NavIcon from '#lib/components/NavIcon.svelte';

	// The chat route itself. On a phone the layout shows the inbox and this stays out of sight; from
	// 1024 px the inbox is the start pane and this is the pane beside it while no thread is open.
</script>

<svelte:head><title>Messages · {__PRODUCT_NAME__}</title></svelte:head>

<section class="none" aria-labelledby="none-title">
	<span class="mark" aria-hidden="true"><NavIcon name="chat" size={48} /></span>
	<h2 id="none-title">Your messages</h2>
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed app path -->
	<a class="send" href="/chat/new">Send message</a>
</section>

<style>
	.none {
		display: grid;
		justify-items: center;
		align-content: center;
		gap: var(--space-3);
		min-block-size: 100dvh;
		padding: var(--space-5) var(--gutter);
		text-align: center;
	}
	.mark {
		display: grid;
		place-items: center;
		inline-size: 96px;
		block-size: 96px;
		border: 2px solid var(--text);
		border-radius: 50%;
		color: var(--text);
	}
	h2 {
		margin: 0;
		font-size: var(--text-lg);
		font-weight: 700;
	}
	.send {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--on-accent);
		font-size: var(--text-chrome);
		font-weight: 600;
		text-decoration: none;
	}
</style>
