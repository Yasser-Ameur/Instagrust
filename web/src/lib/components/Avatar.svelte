<script lang="ts">
	import type { UserBrief } from '#lib/api/types.ts';
	import ThumbHashImage from './ThumbHashImage.svelte';
	import { firstGrapheme } from './grapheme.ts';

	type Props = { user: UserBrief; size?: number };

	let { user, size = 32 }: Props = $props();

	// Without a picture the avatar shows the first character of the display name, or of the username.
	const initial = $derived(
		firstGrapheme((user.display_name || user.username).trim()).toLocaleUpperCase() || '?'
	);
</script>

<span class="avatar" data-avatar style:--size="{size}px">
	{#if user.avatar}
		<ThumbHashImage image={user.avatar} alt="" sizes="{size}px" />
	{:else}
		<span class="initial" aria-hidden="true">{initial}</span>
	{/if}
</span>

<style>
	.avatar {
		display: inline-grid;
		place-items: center;
		flex: none;
		width: var(--size);
		height: var(--size);
		border-radius: 50%;
		overflow: hidden;
		background: var(--placeholder);
		box-shadow: inset 0 0 0 1px var(--border);
	}
	.initial {
		font-size: calc(var(--size) * 0.45);
		font-weight: 600;
		line-height: 1;
		color: var(--text-muted);
	}
</style>
