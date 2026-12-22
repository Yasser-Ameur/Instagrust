<script lang="ts">
	import { onDestroy } from 'svelte';
	import { sharePost } from '#lib/events/share.ts';
	import { postHref } from '#lib/feed/links.ts';
	import NavIcon from './NavIcon.svelte';

	// Shares the post's link (events/share.ts): the device's share sheet where the browser has
	// one, else the link copied, said for 3 s. When neither works the link shows in a field, chosen
	// whole, to be copied by hand.
	// `label` gives the button its words in a menu; without it the button is an icon in the action row.
	type Props = { postId: string; requestId?: string; label?: string };

	let { postId, requestId, label }: Props = $props();

	let said = $state('');
	let manual = $state('');
	let timer: ReturnType<typeof setTimeout> | undefined;
	onDestroy(() => clearTimeout(timer));

	async function share() {
		const href = postHref(postId);
		if (href === null) return;
		const url = new URL(href, location.href).href;
		const outcome = await sharePost(postId, requestId, url);
		clearTimeout(timer);
		if (outcome === 'copied') {
			manual = '';
			said = 'Link copied.';
			timer = setTimeout(() => (said = ''), 3000);
		} else if (outcome === 'manual') {
			said = '';
			manual = url;
		}
	}

	const uid = $props.id();
</script>

<button class={label ? 'item' : 'action'} type="button" onclick={share}>
	{#if label}
		{label}
	{:else}
		<NavIcon name="share" />
		<span class="visually-hidden">Share</span>
	{/if}
</button>
<span class="said" role="status">{said}</span>
{#if manual}
	<span class="manual">
		<label for="{uid}-link">Copy this link</label>
		<input
			id="{uid}-link"
			type="url"
			readonly
			value={manual}
			autocomplete="off"
			onfocus={(e) => e.currentTarget.select()}
		/>
	</span>
{/if}

<style>
	.said {
		align-self: center;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	/* Out of the row while empty, but kept, so the sentence is announced when it comes. */
	.said:empty {
		position: absolute;
	}
	.manual {
		display: flex;
		flex-basis: 100%;
		flex-direction: column;
		gap: var(--space-1);
		font-size: var(--text-sm);
	}
	input {
		min-block-size: var(--touch);
		padding: 0 var(--space-2);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--bg);
		color: var(--text);
		font: inherit;
		font-size: 1rem;
	}
</style>
