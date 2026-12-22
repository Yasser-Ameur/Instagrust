<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { UserBrief } from '#lib/api/types.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import Avatar from '#lib/components/Avatar.svelte';
	import FollowButton from '#lib/components/FollowButton.svelte';
	import { profileHref } from './links.ts';

	// One user in a list: avatar, bold username and the muted display name, linking to the profile. A username
	// that does not have the users table shape gets no link. `index` numbers the links of a list
	// that the arrow keys move through. The viewer's own row has no follow button.
	type Props = {
		user: UserBrief;
		follow?: boolean;
		// A text Follow in the right column, not the filled button.
		compact?: boolean;
		index?: number;
		actions?: Snippet;
	};

	let { user, follow = false, compact = false, index, actions }: Props = $props();

	const href = $derived(profileHref(user.username));
	const shown = $derived(user.display_name.trim() || user.username);
</script>

{#snippet who()}
	<Avatar {user} size={44} />
	<span class="names">
		<span class="display"><bdi>{user.username}</bdi></span>
		{#if shown !== user.username}<span class="handle"><bdi>{shown}</bdi></span>{/if}
	</span>
{/snippet}

<li class="row" data-id={user.id}>
	{#if href}
		<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by profileHref from a checked username -->
		<a class="who" {href} data-index={index}>{@render who()}</a>
	{:else}
		<span class="who">{@render who()}</span>
	{/if}
	{#if follow && user.id !== me.value?.user.id}
		<FollowButton userId={user.id} username={user.username} initial="none" {compact} />
	{/if}
	{@render actions?.()}
</li>

<style>
	.row {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding: var(--space-1) var(--gutter);
		min-inline-size: 0;
	}
	.who {
		display: flex;
		flex: 1;
		align-items: center;
		gap: var(--space-3);
		min-block-size: var(--touch);
		min-inline-size: 0;
		color: var(--text);
		text-decoration: none;
	}
	/* Hover is decoration only, for pointers that hover; a tap leaves no stuck state. */
	@media (hover: hover) {
		a.who:hover .display {
			text-decoration: underline;
		}
	}
	.names {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
	}
	.display,
	.handle {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.display {
		font-weight: 600;
	}
	.handle {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
</style>
