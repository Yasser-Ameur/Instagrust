<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import { page } from '$app/state';
	import PostCard from '#lib/components/PostCard.svelte';
	import PageBar from '#lib/components/PageBar.svelte';
	import { profileHref } from '#lib/feed/links.ts';
	import { focusInside, landFocus } from '#lib/focus.ts';
	import { feedMessage } from '#lib/feed/messages.ts';
	import NotFound from '#lib/feed/NotFound.svelte';
	import { PostPage } from '#lib/feed/post_page.svelte.ts';

	// One post (post_page.svelte.ts). A post that does not exist or may not be seen gets the
	// neutral page. The back control goes back in history, or to the author's profile when the
	// post was opened from outside the app. Until the post arrives the card's place is held at the
	// height of a square photo, so its arrival moves nothing below. While the post is processing
	// the photo, or the words of its failure, comes in the frame it showed, so nothing moves.

	const view = new PostPage();
	let stateBox: HTMLElement | undefined = $state();
	let heading: HTMLElement | undefined = $state();

	const id = $derived(page.params.id ?? '');

	async function load(postId: string): Promise<void> {
		const retried = focusInside(stateBox);
		if (!(await view.load(postId))) return;
		await tick();
		landFocus(retried, heading, stateBox?.querySelector('button'));
	}

	$effect(() => {
		const postId = id;
		untrack(() => void load(postId));
	});

	onDestroy(() => view.stop());
</script>

<svelte:head>
	<title>{view.post ? `Post by ${view.post.author.username}` : 'Post'} · {__PRODUCT_NAME__}</title>
</svelte:head>

<PageBar
	phoneOnly
	title="Post"
	back={(view.post && profileHref(view.post.author.username)) || ''}
/>

{#if view.notFound}
	<NotFound />
{:else if view.failure}
	<section class="state" role="alert" bind:this={stateBox}>
		<h1>Post</h1>
		<p>{feedMessage('post', view.failure)}</p>
		<button type="button" onclick={() => load(id)}>Try again</button>
	</section>
{:else if view.post}
	<h1 class="visually-hidden" tabindex="-1" bind:this={heading}>
		Post by <bdi>{view.post.author.username}</bdi>
	</h1>
	<div class="wide-page">
		<PostCard post={view.post} priority keepRatio={view.kept} detail />
	</div>
{:else}
	<p class="visually-hidden" role="status">Loading</p>
	<div class="hold" aria-hidden="true"></div>
{/if}

<style>
	/* A post's header row, a square photo and its action row: what the card mostly takes. The
	   photo is never taller than the screen less the app chrome (PostMedia.svelte). */
	.hold {
		block-size: calc(min(100vw, var(--column), 100vh - var(--chrome-block)) + 7.5rem);
		block-size: calc(min(100vw, var(--column), 100dvh - var(--chrome-block)) + 7.5rem);
	}
	.state {
		padding: var(--space-5) var(--gutter);
	}
	.state h1 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	.state p {
		margin: 0 0 var(--space-3);
	}
	button {
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
</style>
