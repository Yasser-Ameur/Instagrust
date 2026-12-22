<script lang="ts">
	import type { PostView } from '#lib/api/types.ts';
	import { postHref } from '#lib/feed/links.ts';
	import { describePost, failureWords, tileCover } from '#lib/feed/unpublished.ts';
	import ThumbHashImage from './ThumbHashImage.svelte';

	// One of the author's own posts still processing or failed, as a cell of their profile grid
	// before the published posts (DESIGN 6.5). Only the author's first grid page carries these
	// posts. A processing tile links to its post. A failed tile has no link, since a failed post can
	// only be deleted: it says its cause in words and offers Delete, a touch target 8 px inside the
	// tile; the tile grows past a square to hold them. Each badge is words on a pill, never a colour
	// alone. `deleting` says its delete runs; `group` is the id of the words naming the group.
	type Props = {
		post: PostView;
		ondelete: (p: PostView) => void;
		deleting: boolean;
		group: string;
	};

	let { post: p, ondelete, deleting, group }: Props = $props();
	const description = $derived(describePost(p));
</script>

{#if p.state === 'failed'}
	<li class="tile failed" data-entry={p.id} aria-describedby={group}>
		<span class="badge">Failed</span>
		<p class="why">{failureWords(p)}</p>
		<button
			type="button"
			class="delete"
			data-delete={p.id}
			aria-label={`Delete failed post: ${description}`}
			aria-busy={deleting ? 'true' : undefined}
			onclick={() => !deleting && ondelete(p)}
		>
			Delete
		</button>
	</li>
{:else}
	{@const href = postHref(p.id)}
	{@const image = tileCover(p.media[0])}
	<li class="tile" data-entry={p.id} aria-describedby={group}>
		{#if href}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by postHref from a checked id -->
			<a {href} class="cell">
				{#if image}
					<ThumbHashImage {image} alt={description} sizes="(min-width: 640px) 200px, 33vw" />
				{:else}
					<span class="empty" dir="auto">{description}</span>
				{/if}
				<span class="badge">Processing</span>
			</a>
		{/if}
	</li>
{/if}

<style>
	/* Square by default; content taller than the square grows the tile and its row. */
	.tile {
		position: relative;
		aspect-ratio: 1;
		min-inline-size: 0;
		background: var(--placeholder);
	}
	.cell {
		position: relative;
		display: block;
		width: 100%;
		height: 100%;
		overflow: hidden;
		color: var(--text-muted);
		text-decoration: none;
	}
	.cell:focus-visible {
		outline-offset: -3px;
	}
	.empty {
		display: grid;
		place-items: center;
		height: 100%;
		padding: var(--space-2);
		overflow: hidden;
		font-size: var(--text-sm);
		text-align: center;
		overflow-wrap: anywhere;
	}
	.badge {
		padding: 0 var(--space-2);
		border-radius: 999px;
		background: var(--scrim);
		color: var(--on-scrim);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	.cell .badge {
		position: absolute;
		inset-block-start: var(--space-1);
		inset-inline-start: var(--space-1);
	}
	.failed {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-1);
		padding: var(--space-2);
	}
	.why {
		flex: 1;
		margin: 0;
		color: var(--text);
		font-size: var(--text-sm);
		line-height: 1.3;
		overflow-wrap: anywhere;
	}
	.delete {
		align-self: stretch;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-2);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
		touch-action: manipulation;
	}
	.delete[aria-busy='true'] {
		cursor: default;
		opacity: 0.7;
	}
</style>
