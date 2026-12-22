<script lang="ts">
	import type { PostView } from '#lib/api/types.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import { DoubleTap } from '#lib/feed/double_tap.ts';
	import { currentTime, postTime } from '#lib/post_time.svelte.ts';
	import { postHref, profileHref } from '#lib/feed/links.ts';
	import { deleteUnpublished } from '#lib/feed/unpublished.ts';
	import { engagementOf } from '#lib/live/engagement.svelte.ts';
	import Avatar from './Avatar.svelte';
	import NavIcon from './NavIcon.svelte';
	import PostActions from './PostActions.svelte';
	import PostMedia from './PostMedia.svelte';
	import PostMenu from './PostMenu.svelte';

	// requestId and position identify the post's slot in a feed page; they are passed on to the
	// media and the actions, which report views and engagements. priority marks the first post of
	// the page, whose first image is loaded at once. keepRatio is passed on to the media.
	type Props = {
		post: PostView;
		requestId?: string;
		position?: number;
		priority?: boolean;
		keepRatio?: number;
		// The post's own page: the comments are open, and from 1024 px the card is two panes.
		detail?: boolean;
		// The author has a live story: the picture wears the ring and opens it.
		story?: 'new' | 'seen' | null;
	};

	let {
		post,
		requestId,
		position,
		priority = false,
		keepRatio,
		detail = false,
		story = null
	}: Props = $props();

	const uid = $props.id();
	const authorId = `${uid}-author`;

	// The author's profile, when the username has the users table shape.
	const authorHref = $derived(profileHref(post.author.username));
	// The date links to the post's own page.
	const selfHref = $derived(postHref(post.id));

	// How old the post is, read again as the clock ticks; a timestamp that does not parse shows no
	// date rather than breaking the card.
	const date = $derived(postTime(post.published_at ?? post.created_at, currentTime()));

	const engagement = $derived(engagementOf(post));
	const own = $derived(post.author.id === me.value?.user.id);

	// A double tap or double click on a photo likes the post and pops a heart over it; a post the
	// viewer already likes only gets the heart, never an unlike. The like button is the way for the
	// keyboard. Mouse presses are the browser's double click; touch is timed here, since a double
	// tap does not always become one.
	const tapper = new DoubleTap();
	let burst = $state(0);
	let burstAt = 0;
	function likeFromMedia(e: Event): void {
		const el = e.target;
		if (!(el instanceof Element) || !el.closest('[data-media-image]')) return;
		if (el.closest('button, a, input')) return;
		if (post.state !== 'published' || e.timeStamp - burstAt < 600) return;
		burstAt = e.timeStamp;
		if (!engagement.liked) engagement.toggle(requestId);
		burst++;
	}
	function onPointerUp(e: PointerEvent): void {
		if (e.pointerType === 'mouse') return;
		if (tapper.tap(e.clientX, e.clientY, e.timeStamp)) likeFromMedia(e);
	}

	// The caption shows two lines; "more" opens the rest. The button sits over the end of the second
	// line and shows only while the text is cut, so measuring it moves nothing.
	let captionEl: HTMLElement | undefined = $state();
	let cut = $state(false);
	let expanded = $state(false);
	$effect(() => {
		const el = captionEl;
		if (!el || expanded) return;
		const measure = () => (cut = el.scrollHeight > el.clientHeight + 1);
		measure();
		const watch = new ResizeObserver(measure);
		watch.observe(el);
		return () => watch.disconnect();
	});

	let gone = $state(false);
	let failure = $state('');
	async function remove(): Promise<void> {
		failure = '';
		try {
			await deleteUnpublished(post.id);
			gone = true;
		} catch {
			failure = 'The post could not be deleted. Try again.';
		}
	}
</script>

{#snippet captionBlock()}
	{#if post.caption}
		<!-- dir="auto" skips the bdi, so the caption's own text sets the paragraph direction. -->
		<div class="caption-box">
			<p class="caption" class:open={expanded} dir="auto" bind:this={captionEl}>
				<bdi class="username">{post.author.username}</bdi>
				{post.caption}
			</p>
			<button
				class="more"
				class:cut={cut && !expanded}
				type="button"
				aria-expanded={expanded}
				onclick={() => (expanded = true)}
			>
				more
			</button>
		</div>
	{/if}
{/snippet}

<!-- The two pane post page: the caption is the first row of the list, drawn as a comment. -->
{#snippet paneCaption()}
	{#if post.caption}
		<div class="lead-row">
			<Avatar user={post.author} size={32} />
			<div class="lead-main">
				<p class="lead-body" dir="auto">
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by profileHref from a checked username -->
					<a class="lead-author" href={authorHref}>{post.author.username}</a>
					{post.caption}
				</p>
				{#if date}
					<time datetime={date.datetime} title={date.title}>{date.text}</time>
				{/if}
			</div>
		</div>
	{/if}
{/snippet}

{#snippet stamp()}
	{#if date}
		<p class="stamp"><time datetime={date.datetime} title={date.title}>{date.text}</time></p>
	{/if}
{/snippet}

{#if gone}
	<p class="gone" role="status">Post deleted.</p>
{:else}
	<article class="post" class:detail aria-labelledby={authorId}>
		<!-- Without an href (a username or id that does not check) an <a> is plain text, not a link:
	     one element for both cases, rather than a block choosing between two, which every card
	     paid for while scrolling. -->
		<header class="head">
			{#if story}
				<!-- eslint-disable svelte/no-navigation-without-resolve -- built from a user id the server sent, and the app has no base path -->
				<a
					class="story-link"
					href="/stories/{encodeURIComponent(post.author.id)}"
					aria-label="View the story of {post.author.username}, {story}"
				>
					<span class="ring {story}">
						<span class="gap"><Avatar user={post.author} size={32} /></span>
					</span>
				</a>
				<!-- eslint-enable svelte/no-navigation-without-resolve -->
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by profileHref from a checked username -->
				<a class="author" href={authorHref}>
					<span class="username" id={authorId} dir="auto">{post.author.username}</span>
				</a>
			{:else}
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by profileHref from a checked username -->
				<a class="author" href={authorHref}>
					<Avatar user={post.author} size={32} />
					<span class="username" id={authorId} dir="auto">{post.author.username}</span>
				</a>
			{/if}
			{#if date}
				<span class="dot" aria-hidden="true">·</span>
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by postHref from a checked id -->
				<a class="when" href={selfHref}>
					<time datetime={date.datetime} title={date.title}>{date.text}</time>
				</a>
			{/if}
			{#if post.state === 'published'}
				<PostMenu {post} {requestId} {own} ondelete={remove} />
			{/if}
		</header>
		{#if failure}<p class="failure" role="alert">{failure}</p>{/if}

		<!-- The like button is the keyboard's way to the same action. -->
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div class="media" onpointerup={onPointerUp} ondblclick={likeFromMedia}>
			<PostMedia media={post.media} {requestId} {position} {priority} {keepRatio} />
			{#key burst}
				{#if burst > 0}
					<span class="burst" aria-hidden="true"><NavIcon name="heart" filled size={96} /></span>
				{/if}
			{/key}
		</div>

		{#if post.state === 'published'}
			<PostActions
				{post}
				{requestId}
				{position}
				caption={captionBlock}
				openComments={detail}
				lead={detail ? paneCaption : undefined}
				stamp={detail ? stamp : undefined}
			/>
		{:else}
			{@render captionBlock()}
		{/if}
	</article>
{/if}

<style>
	/* No border or shadow: a post is the width of the page on a phone and separated by space. */
	.post {
		background: var(--bg);
	}
	.head {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		padding: 0 var(--space-1) 0 var(--space-3);
	}
	.author {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-height: var(--touch);
		min-inline-size: var(--touch);
		color: var(--text);
		text-decoration: none;
	}
	.username {
		font-weight: 600;
	}
	/* The ring: accent to amber for a new story, grey once seen, a 2 px gap of the page's colour. */
	.story-link {
		display: inline-grid;
		place-items: center;
		flex: none;
		min-inline-size: var(--touch);
		min-block-size: var(--touch);
		margin-inline-start: -6px;
	}
	.ring {
		display: inline-grid;
		padding: 2px;
		border-radius: 50%;
	}
	.ring.new {
		background: linear-gradient(45deg, var(--ring-from), var(--ring-to));
	}
	.ring.seen {
		background: var(--ring-seen);
	}
	.ring .gap {
		display: grid;
		padding: 2px;
		border-radius: 50%;
		background: var(--bg);
	}
	.story-link + .author {
		margin-inline-start: -2px;
	}
	/* A long username shrinks to an ellipsis instead of running into the date. */
	.author .username {
		min-width: 0;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.dot {
		flex: none;
		color: var(--text-muted);
	}
	/* The time changes as it ages ("now", "9 min", "10 min"): a box wide enough for every age under
	   a week, its text at the start, keeps the box and the text where they are, so nothing shifts. */
	time {
		flex: none;
		min-inline-size: 3.5em;
		color: var(--text-muted);
		font-size: var(--text-meta);
	}
	.when {
		display: inline-flex;
		flex: 1;
		align-items: center;
		min-block-size: var(--touch);
		color: var(--text-muted);
		text-decoration: none;
	}
	/* Hover is decoration only, for pointers that hover; a tap leaves no stuck state. */
	@media (hover: hover) {
		.when:hover {
			text-decoration: underline;
		}
	}
	.media {
		position: relative;
		touch-action: manipulation;
	}
	/* The heart over the photo: it pops and fades. Without motion it shows still, briefly. */
	.burst {
		position: absolute;
		inset: 0;
		display: grid;
		place-items: center;
		color: #ffffff;
		filter: drop-shadow(0 2px 12px rgb(0 0 0 / 0.45));
		pointer-events: none;
		animation: fade-out 600ms linear forwards;
	}
	@media (prefers-reduced-motion: no-preference) {
		.burst {
			animation: pop-fade 700ms var(--ease) forwards;
		}
	}
	@keyframes fade-out {
		0%,
		70% {
			opacity: 1;
		}
		100% {
			opacity: 0;
		}
	}
	@keyframes pop-fade {
		0% {
			opacity: 0;
			transform: scale(0.6);
		}
		25% {
			opacity: 1;
			transform: scale(1.15);
		}
		45% {
			transform: scale(1);
		}
		80% {
			opacity: 1;
		}
		100% {
			opacity: 0;
			transform: scale(1);
		}
	}
	.caption-box {
		position: relative;
		padding: var(--space-1) var(--space-3) var(--space-2);
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
	}
	.caption {
		margin: 0;
		overflow: hidden;
		overflow-wrap: anywhere;
		white-space: pre-line;
		display: -webkit-box;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
	}
	.caption.open {
		display: block;
		overflow: visible;
	}
	/* Over the end of the second line, on the page's own colour; 44 px tall to press. */
	.more {
		position: absolute;
		inset-block-start: calc(var(--space-1) + var(--leading-chrome));
		inset-inline-end: var(--space-3);
		padding: 0 0 0 var(--space-3);
		border: 0;
		background: linear-gradient(to right, transparent, var(--bg) 0.75rem);
		color: var(--text-muted);
		font: inherit;
		line-height: var(--leading-chrome);
		cursor: pointer;
		visibility: hidden;
	}
	.more::before {
		content: '';
		position: absolute;
		inset: -13px 0;
	}
	.more.cut {
		visibility: visible;
	}
	.failure {
		margin: 0;
		padding: 0 var(--space-3) var(--space-2);
		color: var(--like);
		font-size: var(--text-chrome);
		font-weight: 600;
	}
	.gone {
		margin: 0;
		padding: var(--space-5) var(--gutter);
		color: var(--text-muted);
		text-align: center;
	}
	.lead-row {
		display: flex;
		align-items: flex-start;
		gap: var(--space-3);
	}
	.lead-main {
		flex: 1;
		min-inline-size: 0;
	}
	.lead-body {
		margin: 0;
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
		overflow-wrap: anywhere;
		white-space: pre-line;
	}
	.lead-author {
		color: var(--text);
		font-weight: 600;
		text-decoration: none;
	}
	.lead-main time,
	.stamp time {
		color: var(--text-muted);
		font-size: var(--text-meta);
	}
	.stamp {
		margin: 0;
		padding: 0 var(--space-4) var(--space-2);
	}
	/* The post's own page from 1024 px: the photo to the left, its height following the photo, and a
	   column of 400 px to the right. The header is 60 px with a hairline; the caption and the
	   comments scroll; the action row, the likes, the date and the comment box stay at the foot. */
	@media (min-width: 1024px) {
		.post.detail {
			display: grid;
			grid-template-columns: minmax(0, 1fr) 400px;
			grid-template-rows: 60px minmax(0, 1fr);
			max-block-size: min(860px, calc(100dvh - 48px));
			padding: 0;
			border: 1px solid var(--hairline);
			border-radius: var(--radius-sm);
			overflow: hidden;
		}
		.post.detail .media {
			display: grid;
			grid-column: 1;
			grid-row: 1 / -1;
			align-content: center;
			min-block-size: 0;
			background: var(--bg);
		}
		.post.detail .media :global(.frame) {
			max-inline-size: calc(min(860px, 100dvh - 48px) * var(--ratio));
			border-radius: 0;
		}
		.post.detail .head {
			grid-column: 2;
			grid-row: 1;
			padding-inline: var(--space-4) var(--space-2);
			border-block-end: 1px solid var(--hairline);
		}
		.post.detail .head .dot,
		.post.detail .head .when {
			display: none;
		}
		.post.detail .head :global(.avatar) {
			margin: 0;
		}
		.post.detail :global(.post-actions) {
			grid-column: 2;
			grid-row: 2;
			min-block-size: 0;
		}
		.post.detail .caption-box,
		.post.detail .failure {
			padding-inline: 0;
		}
		.post.detail .more {
			inset-inline-end: 0;
		}
	}
	@media (min-width: 768px) {
		.post {
			padding-block-end: var(--space-4);
			border-block-end: 1px solid var(--hairline);
		}
		.head {
			padding-inline-start: 0;
		}
		.caption-box,
		.failure {
			padding-inline: 0;
		}
		.more {
			inset-inline-end: 0;
		}
	}
</style>
