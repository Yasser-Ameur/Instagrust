<script lang="ts">
	import type { Engagement } from '#lib/live/engagement.svelte.ts';
	import NavIcon from './NavIcon.svelte';

	// Likes or unlikes the post (events/like.ts). A toggle: aria-pressed says whether the viewer
	// likes it, and the heart fills. The tap shows at once; the action row says why a like failed.
	type Props = { engagement: Engagement; requestId?: string };

	let { engagement, requestId }: Props = $props();
	// The heart pops when the viewer's own tap likes the post, never when a liked post first shows.
	let popped = $state(false);
</script>

<button
	class="action like"
	class:on={engagement.liked}
	class:pop={popped && engagement.liked}
	type="button"
	aria-pressed={engagement.liked}
	onclick={() => {
		popped = true;
		engagement.toggle(requestId);
	}}
>
	<NavIcon name="heart" filled={engagement.liked} />
	<span class="visually-hidden">Like</span>
</button>

<style>
	/* The like colour, whose contrast on both backgrounds is in DESIGN.md. */
	.on {
		color: var(--like);
	}
	@media (prefers-reduced-motion: no-preference) {
		.pop :global(.icon) {
			animation: pop var(--dur-sheet) var(--ease);
		}
	}
	@keyframes pop {
		40% {
			transform: scale(1.3);
		}
	}
</style>
