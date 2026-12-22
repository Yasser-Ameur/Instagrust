<script lang="ts">
	import { initials } from '#lib/chat/group.ts';

	// The round badge of a group: the first letters of its first two other members. It is
	// decoration, the group's name stands beside it.
	let { names, size = 40 }: { names: string[]; size?: number } = $props();
</script>

<span class="badge" aria-hidden="true" style:--size="{size}px">{initials(names)}</span>

<style>
	.badge {
		display: inline-grid;
		place-items: center;
		flex: none;
		inline-size: var(--size);
		block-size: var(--size);
		border-radius: 50%;
		background: var(--placeholder);
		box-shadow: inset 0 0 0 1px var(--border);
		color: var(--text-muted);
		font-size: calc(var(--size) * 0.38);
		font-weight: 600;
		line-height: 1;
	}
</style>
