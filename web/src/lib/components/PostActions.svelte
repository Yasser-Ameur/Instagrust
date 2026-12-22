<script lang="ts">
	import { onMount, type Component, type Snippet } from 'svelte';
	import type { PostView } from '#lib/api/types.ts';
	import { likeMessage } from '#lib/events/like.ts';
	import { engagementOf, type Engagement } from '#lib/live/engagement.svelte.ts';
	import LikeButton from './LikeButton.svelte';
	import NavIcon from './NavIcon.svelte';
	import ShareButton from './ShareButton.svelte';

	// The row of actions under a published post: like, comments and share, then "N likes", the
	// caption the card hands in, and "View all N comments", whose counts follow the counter stream
	// while any of the card shows (live/watch.ts). Report and Delete are in the card's three dots.
	// requestId and position identify the feed slot: the writes carry the request id, and the card
	// reports its view when the reader leaves it (events/seen.ts). The comments open below the
	// row; their code loads on the first open, as the feed's first paint does not need it.

	// openComments opens the list as the row mounts: the post page shows the comments at once.
	type Props = {
		post: PostView;
		requestId?: string;
		position?: number;
		caption?: Snippet;
		openComments?: boolean;
		// The caption drawn as the first comment, and the date line, for the two pane post page.
		lead?: Snippet;
		stamp?: Snippet;
	};

	let { post, requestId, position, caption, openComments = false, lead, stamp }: Props = $props();

	// From 1024 px the post's own page is two panes: the list scrolls and the row, the likes, the
	// date and the comment box stay at the foot of the column.
	let wide = $state(typeof matchMedia === 'function' && matchMedia('(min-width: 1024px)').matches);
	const pane = $derived(openComments && wide);
	onMount(() => {
		const query = matchMedia('(min-width: 1024px)');
		const change = () => (wide = query.matches);
		query.addEventListener('change', change);
		change();
		return () => query.removeEventListener('change', change);
	});

	const engagement = $derived(engagementOf(post));
	let root: HTMLElement | undefined = $state();
	let open = $state(false);
	// The comment list once its code arrived, and whether that failed. Plain state rather than an
	// await block or an attachment: either would add its runtime to the chunk every route loads.
	let List: Component<{
		post: PostView;
		requestId?: string;
		engagement: Engagement;
		pane?: boolean;
		lead?: Snippet;
		foot?: Snippet;
	}> | null = $state(null);
	let failed = $state(false);

	const number = new Intl.NumberFormat();
	const count = (n: number, one: string, many: string) =>
		`${number.format(n)} ${n === 1 ? one : many}`;

	// Watches the card this row belongs to, once its code arrived after the first paint: whether
	// it shows, for the live counts, and the stay, for the view report (live/card.ts). A code
	// that does not arrive leaves the row as it is: counts as loaded, no view report.
	$effect(() => {
		if (!root) return;
		const el = root.closest('article') ?? root;
		const first = post.media[0];
		const e = engagement;
		const card = {
			postId: post.id,
			requestId,
			position,
			video: first?.kind === 'video',
			durationMs: first?.duration_ms ?? null
		};
		let stop: (() => void) | null = null;
		let gone = false;
		import('#lib/live/card.ts').then(
			(m) => {
				if (!gone) stop = m.watchCard(el, card, (c) => e.setCounts(c.likes, c.comments));
			},
			() => {}
		);
		return () => {
			gone = true;
			stop?.();
		};
	});

	async function toggle() {
		open = !open;
		if (!open || List) return;
		failed = false;
		try {
			List = (await import('./CommentList.svelte')).default;
		} catch {
			failed = true;
		}
	}

	onMount(() => {
		if (openComments) void toggle();
	});

	const uid = $props.id();
</script>

{#snippet foot()}
	<div class="row">
		<LikeButton {engagement} {requestId} />
		<button
			class="action"
			type="button"
			onclick={() => root?.querySelector<HTMLTextAreaElement>('textarea')?.focus()}
		>
			<NavIcon name="comment" />
			<span class="visually-hidden">Comments</span>
		</button>
		<ShareButton postId={post.id} {requestId} />
	</div>
	<p class="counts"><bdi>{count(engagement.shownLikes, 'like', 'likes')}</bdi></p>
	{@render stamp?.()}
{/snippet}

{#if post.state === 'published' && pane}
	<div class="post-actions pane" bind:this={root}>
		{#if List}
			<List {post} {requestId} {engagement} pane {lead} {foot} />
		{:else}
			<div class="scroll">
				{@render lead?.()}
				{#if failed}
					<p class="note" role="alert">The comments could not be loaded.</p>
					<button class="retry" type="button" onclick={() => void toggle()}>Try again</button>
				{:else}
					<p class="note" role="status">Loading comments</p>
				{/if}
			</div>
			<div class="foot">{@render foot()}</div>
		{/if}
		{#if engagement.failure}
			<p class="error" role="alert">{likeMessage(engagement.failure)}</p>
		{/if}
	</div>
{:else if post.state === 'published'}
	<div class="post-actions" bind:this={root}>
		<div class="row">
			<LikeButton {engagement} {requestId} />
			<button
				class="action"
				type="button"
				aria-expanded={open}
				aria-controls="{uid}-comments"
				onclick={toggle}
			>
				<NavIcon name="comment" />
				<span class="visually-hidden">Comments</span>
			</button>
			<ShareButton postId={post.id} {requestId} />
		</div>
		<p class="counts"><bdi>{count(engagement.shownLikes, 'like', 'likes')}</bdi></p>
		{@render caption?.()}
		{#if engagement.comments > 0 && !openComments}
			<button
				class="all"
				type="button"
				aria-expanded={open}
				aria-controls="{uid}-comments"
				onclick={toggle}
			>
				{engagement.comments === 1
					? 'View 1 comment'
					: `View all ${number.format(engagement.comments)} comments`}
			</button>
		{/if}
		{#if engagement.failure}
			<p class="error" role="alert">{likeMessage(engagement.failure)}</p>
		{/if}
		<div id="{uid}-comments">
			{#if open}
				{#if List}
					<List {post} {requestId} {engagement} />
				{:else if failed}
					<p class="note" role="alert">The comments could not be loaded.</p>
					<button
						class="retry"
						type="button"
						onclick={() => {
							open = false;
							void toggle();
						}}
					>
						Try again
					</button>
				{:else}
					<p class="note" role="status">Loading comments</p>
				{/if}
			{/if}
		</div>
	</div>
{/if}

<style>
	.row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-1);
		padding: 0 var(--space-1);
	}
	.post-actions :global(.action) {
		display: inline-grid;
		place-items: center;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--text);
		cursor: pointer;
	}
	.post-actions :global(.action.on) {
		color: var(--like);
	}
	@media (hover: hover) {
		.post-actions :global(.action:not(.on):hover) {
			color: var(--text-muted);
		}
	}
	.post-actions :global(.action:active) {
		opacity: 0.6;
	}
	.counts,
	.note,
	.error {
		margin: 0;
		padding: 0 var(--space-3) var(--space-1);
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
	}
	.counts {
		font-weight: 600;
	}
	/* "View all N comments": muted text, a 44 px target that overlaps the room around it. */
	.all {
		display: flex;
		align-items: center;
		min-block-size: var(--touch);
		margin-block: calc(-1 * var(--space-2));
		padding: 0 var(--space-3);
		border: 0;
		background: none;
		color: var(--text-muted);
		font: inherit;
		font-size: var(--text-chrome);
		cursor: pointer;
	}
	/* From 768 px the column has no gutter, so the lines start at the photo's edge. */
	@media (min-width: 768px) {
		.counts,
		.note,
		.error,
		.all {
			padding-inline: 0;
		}
	}
	.note {
		color: var(--text-muted);
	}
	/* The pane: the column is a flex column, the list scrolling above a foot that stays. */
	.pane {
		display: flex;
		flex-direction: column;
		min-block-size: 0;
		block-size: 100%;
		padding: 0;
		overflow: hidden;
	}
	.pane .scroll {
		flex: 1;
		min-block-size: 0;
		padding: var(--space-4);
		overflow-y: auto;
	}
	.pane .foot {
		flex: none;
		border-block-start: 1px solid var(--hairline);
	}
	.pane .row {
		padding: var(--space-1) var(--space-3);
	}
	.pane .counts {
		padding-inline: var(--space-4);
		font-size: 0.875rem;
		font-weight: 600;
	}
	.error {
		color: var(--accent);
		font-weight: 600;
	}
	.retry {
		min-block-size: var(--touch);
		margin: 0 var(--space-3) var(--space-3);
		padding: 0 var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		cursor: pointer;
	}
</style>
