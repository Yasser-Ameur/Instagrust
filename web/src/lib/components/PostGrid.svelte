<script lang="ts">
	import type { PostView } from '#lib/api/types.ts';
	import { postHref } from '#lib/feed/links.ts';
	import { describePost as alt, tileCover as cover } from '#lib/feed/unpublished.ts';
	import type { Lead } from '#lib/feed/own_tiles.svelte.ts';
	import NavIcon from './NavIcon.svelte';
	import ThumbHashImage from './ThumbHashImage.svelte';
	import UnpublishedTile from './UnpublishedTile.svelte';

	// A profile's posts as square tiles, three to a row, each linking to its post page. A tile
	// shows the first media's smallest fitting rendition (or a video's poster) over its ThumbHash;
	// a post still processing or failed shows that in words, which only its author ever gets
	// (PRD section 6). `spacer` is the height of rows dropped above, held as the grid's own top
	// padding so the grid box itself never moves when rows leave or come back.
	//
	// On the author's own profile `lead` holds the first cells: their processing and failed posts
	// as tiles, and a post that published since in the cell its tile had, so nothing moves when it
	// publishes. One list cannot name a group inside it, so each tile is described by the words
	// "Processing and failed posts".
	type Props = {
		posts: PostView[];
		spacer?: number;
		lead?: Lead[];
		ondelete?: (p: PostView) => void;
		deleting?: ReadonlySet<string>;
		// 'profile' tiles are 3 to 4 portrait; 'explore' tiles are square, and every fifth one is
		// two rows tall, in the first and the last column in turn.
		variant?: 'profile' | 'explore';
	};

	let {
		posts,
		spacer = 0,
		lead = [],
		ondelete = () => {},
		deleting = new Set(),
		variant = 'profile'
	}: Props = $props();
	const GROUP = 'unpublished-group';

	function badge(p: PostView): string | null {
		if (p.state === 'processing') return 'Processing';
		if (p.state === 'failed') return 'Failed';
		return null;
	}
</script>

{#if lead.some((c) => c.tile)}
	<span id={GROUP} hidden>Processing and failed posts</span>
{/if}
<ul
	class="grid"
	class:explore={variant === 'explore'}
	style:padding-block-start={spacer > 0 ? `${spacer}px` : null}
>
	{#each lead as c (c.post.id)}
		{#if c.tile}
			<UnpublishedTile post={c.post} {ondelete} deleting={deleting.has(c.post.id)} group={GROUP} />
		{:else}
			{@render entry(c.post)}
		{/if}
	{/each}
	{#each posts as p (p.id)}
		{@render entry(p)}
	{/each}
</ul>

{#snippet entry(p: PostView)}
	{@const href = postHref(p.id)}
	{@const image = cover(p.media[0])}
	{@const note = badge(p)}
	<li class="tile" data-entry={p.id}>
		{#if href}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by postHref from a checked id -->
			<a {href} class="cell">
				{#if image}
					<ThumbHashImage {image} alt={alt(p)} sizes="(min-width: 768px) 300px, 33vw" />
				{:else}
					<span class="empty" dir="auto">{alt(p)}</span>
				{/if}
				{#if note}<span class="badge">{note}</span>{/if}
				{#if p.media.length > 1}
					<span class="kind" aria-hidden="true"><NavIcon name="carousel" size={20} /></span>
				{:else if p.kind === 'reel' || p.kind === 'video' || p.media[0]?.kind === 'video'}
					<span class="kind" aria-hidden="true"><NavIcon name="reels" size={20} /></span>
				{/if}
				{#if p.state === 'published'}
					<span class="hover" aria-hidden="true">
						<span><NavIcon name="heart" filled size={20} />{p.counts.likes}</span>
						<span><NavIcon name="comment" filled size={20} />{p.counts.comments}</span>
					</span>
				{/if}
			</a>
		{/if}
	</li>
{/snippet}

<style>
	.grid {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 2px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	@media (min-width: 768px) {
		.grid {
			gap: 4px;
		}
	}
	.tile {
		aspect-ratio: 3 / 4;
		min-inline-size: 0;
		background: var(--placeholder);
	}
	.explore {
		grid-auto-flow: dense;
	}
	.explore .tile {
		aspect-ratio: 1;
	}
	.explore .tile:nth-child(10n + 1),
	.explore .tile:nth-child(10n + 6) {
		grid-row: span 2;
		aspect-ratio: auto;
	}
	.explore .tile:nth-child(10n + 1) {
		grid-column: 1;
	}
	.explore .tile:nth-child(10n + 6) {
		grid-column: 3;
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
	.badge,
	.kind {
		position: absolute;
		inset-block-start: var(--space-2);
		color: var(--on-scrim);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	.badge {
		inset-inline-start: var(--space-1);
		padding: 0 var(--space-2);
		border-radius: 999px;
		background: var(--scrim);
	}
	.kind {
		inset-inline-end: var(--space-2);
		display: inline-flex;
		filter: drop-shadow(0 1px 2px rgb(0 0 0 / 0.6));
	}
	/* The counts show over the tile for a pointer that hovers or a keyboard on the link. */
	.hover {
		position: absolute;
		inset: 0;
		display: none;
		align-items: center;
		justify-content: center;
		gap: var(--space-4);
		background: rgb(0 0 0 / 0.38);
		color: var(--on-scrim);
		font-weight: 700;
	}
	.hover span {
		display: inline-flex;
		align-items: center;
		gap: 6px;
	}
	@media (hover: hover) {
		.cell:hover .hover {
			display: flex;
		}
	}
	.cell:focus-visible .hover {
		display: flex;
	}
</style>
