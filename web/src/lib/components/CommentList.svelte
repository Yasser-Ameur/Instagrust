<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import type { CommentView, PostView } from '#lib/api/types.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import { commentMessage, deleteComment, loadComments } from '#lib/events/comments.ts';
	import { profileHref } from '#lib/feed/links.ts';
	import type { Engagement } from '#lib/live/engagement.svelte.ts';
	import { currentTime, postTime } from '#lib/post_time.svelte.ts';
	import Avatar from './Avatar.svelte';
	import CommentBox from './CommentBox.svelte';
	import ReportButton from './ReportButton.svelte';

	// A post's comments, oldest first, 20 a page, with "Load more comments" for the next page and
	// the box for a new one below. The viewer's own comments, and every comment of the viewer's
	// own post, offer Delete, which asks first. A comment posted here joins the end of the list at
	// once; a later page takes its place in id order and never shows it twice. Loaded only when the reader
	// opens the comments (PostActions.svelte), so the feed does not pay for it at first paint.
	// `pane` is the two pane post page: the list scrolls with `lead` (the caption) as its first row,
	// and `foot` (the action row and the counts) sits pinned above the comment box.
	type Props = {
		post: PostView;
		requestId?: string;
		engagement: Engagement;
		pane?: boolean;
		lead?: Snippet;
		foot?: Snippet;
	};

	let { post, requestId, engagement, pane = false, lead, foot }: Props = $props();

	let items: CommentView[] = $state([]);
	let cursor: string | null = null;
	let more = $state(false);
	let loaded = $state(false);
	let busy = $state(false);
	let error = $state('');

	async function load() {
		if (busy) return;
		busy = true;
		error = '';
		try {
			const page = await loadComments(post.id, loaded ? cursor : null);
			const have = new Set(items.map((c) => c.id));
			// Ids grow with time, so the order by id is the order of the comments, one posted here
			// before the later pages arrived included.
			items = [...items, ...page.items.filter((c) => !have.has(c.id))].sort(
				(a, b) => a.id.length - b.id.length || (a.id < b.id ? -1 : 1)
			);
			cursor = page.next_cursor;
			more = page.next_cursor !== null;
			loaded = true;
		} catch (failure) {
			error = commentMessage('load', failure);
		} finally {
			busy = false;
		}
	}

	onMount(() => void load());

	const viewer = $derived(me.value?.user.id ?? null);
	const mayDelete = (c: CommentView) =>
		viewer !== null && (c.author.id === viewer || post.author.id === viewer);

	async function remove(c: CommentView) {
		if (!confirm('Delete this comment? This cannot be undone.')) return;
		error = '';
		try {
			await deleteComment(c.id);
			items = items.filter((x) => x.id !== c.id);
			engagement.addComments(-1);
		} catch (failure) {
			error = commentMessage('delete', failure);
		}
	}

	function posted(c: CommentView) {
		items = [...items, c];
		engagement.addComments(1);
	}
</script>

{#snippet body()}
	{#if items.length > 0}
		<ol class="list">
			{#each items as c (c.id)}
				{@const when = postTime(c.created_at, currentTime())}
				<li>
					<Avatar user={c.author} size={32} />
					<div class="main">
						<p class="body" dir="auto">
							<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by profileHref from a checked username -->
							<a class="author" href={profileHref(c.author.username)}>{c.author.username}</a>
							{c.body}
						</p>
						<div class="meta">
							{#if when}
								<time datetime={when.datetime} title={when.title} dir="auto">{when.text}</time>
							{/if}
							{#if c.author.id !== viewer}
								<ReportButton
									target={{ type: 'comment', id: c.id }}
									noun="comment"
									name="Report comment by {c.author.username}"
								/>
							{/if}
							{#if mayDelete(c)}
								<button class="delete" type="button" onclick={() => remove(c)}>
									Delete<span class="visually-hidden"> comment by {c.author.username}</span>
								</button>
							{/if}
						</div>
					</div>
				</li>
			{/each}
		</ol>
	{:else if loaded}
		<p class="note">No comments yet.</p>
	{:else if !error}
		<p class="note" role="status">Loading comments</p>
	{/if}
	{#if error}
		<p class="error" role="alert">{error}</p>
	{/if}
	{#if more || (error && !loaded)}
		<button class="secondary" type="button" aria-busy={busy ? 'true' : undefined} onclick={load}>
			{loaded ? 'Load more comments' : 'Try again'}
		</button>
	{/if}
{/snippet}

<div class="comments" class:pane>
	{#if pane}
		<div class="scroll">
			{@render lead?.()}
			{@render body()}
		</div>
		<div class="foot">
			{@render foot?.()}
			<CommentBox postId={post.id} {requestId} onposted={posted} />
		</div>
	{:else}
		{@render body()}
		<CommentBox postId={post.id} {requestId} onposted={posted} />
	{/if}
</div>

<style>
	.comments {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-2) var(--gutter) 0;
	}
	.list {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		align-items: flex-start;
		gap: var(--space-3);
		min-inline-size: 0;
	}
	.main {
		flex: 1;
		min-inline-size: 0;
	}
	.body {
		margin: 0;
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
		overflow-wrap: anywhere;
		white-space: pre-line;
	}
	.author {
		color: var(--text);
		font-weight: 600;
		text-decoration: none;
	}
	.meta {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0 var(--space-3);
		color: var(--text-muted);
		font-size: var(--text-meta);
	}
	time {
		color: var(--text-muted);
		font-size: var(--text-meta);
	}
	.note,
	.error {
		margin: 0;
		font-size: var(--text-chrome);
	}
	.note {
		color: var(--text-muted);
	}
	.error {
		color: var(--accent);
		font-weight: 600;
	}
	/* Small text buttons: 12 px to the eye, a 44 px hit area through the pseudo element. */
	.delete,
	.meta :global(button.report-button) {
		position: relative;
		min-block-size: 24px;
		padding: 0;
		border: 0;
		background: none;
		color: var(--text-muted);
		font: inherit;
		font-size: var(--text-meta);
		font-weight: 600;
		cursor: pointer;
	}
	.delete::after,
	.meta :global(button.report-button)::after {
		content: '';
		position: absolute;
		inset: -10px -6px;
	}
	.secondary {
		align-self: flex-start;
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-size: var(--text-chrome);
		font-weight: 600;
		cursor: pointer;
	}
	@media (min-width: 768px) {
		.comments {
			padding-inline: 0;
		}
	}
	/* The pane: the list scrolls over the foot, which stays at the bottom of the column. */
	.comments.pane {
		block-size: 100%;
		min-block-size: 0;
		gap: 0;
		padding: 0;
	}
	.scroll {
		flex: 1;
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		min-block-size: 0;
		padding: var(--space-4);
		overflow-y: auto;
	}
	.foot {
		flex: none;
		border-block-start: 1px solid var(--hairline);
	}
</style>
