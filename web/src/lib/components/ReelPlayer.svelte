<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { api } from '#lib/api/client.ts';
	import type { PostView, Profile } from '#lib/api/types.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import { profileHref } from '#lib/feed/links.ts';
	import { engagementOf } from '#lib/live/engagement.svelte.ts';
	import { postHref } from '#lib/feed/links.ts';
	import Avatar from './Avatar.svelte';
	import FollowButton from './FollowButton.svelte';
	import LazyPlayer from './LazyPlayer.svelte';
	import LikeButton from './LikeButton.svelte';
	import NavIcon from './NavIcon.svelte';
	import PostMenu from './PostMenu.svelte';
	import ShareButton from './ShareButton.svelte';

	// One reel, the full height of the reels list: its video, looping, playing while it is the reel
	// on screen, the sound held by the page (`muted`, `ontogglemute`). Over the foot of the frame
	// sit the author with a Follow pill and a two line caption, a thin progress line under them; a
	// column of actions (like, comments, share, more) is at the side. A tap on the picture pauses
	// or plays it and shows the glyph for a moment. The words of every failure stay as they were.

	type Props = {
		post: PostView;
		active: boolean;
		hold: boolean;
		position: number;
		total: number;
		requestId?: string;
		muted?: boolean;
		ontogglemute?: () => void;
	};

	let {
		post,
		active,
		hold,
		position,
		total,
		requestId,
		muted = true,
		ontogglemute = () => {}
	}: Props = $props();

	const media = $derived(post.media[0]);
	const href = $derived(profileHref(post.author.username));
	const label = $derived(`Reel by ${post.author.username}`);
	const engagement = $derived(engagementOf(post));
	const own = $derived(post.author.id === me.value?.user.id);
	const commentsHref = $derived(postHref(post.id));
	const number = new Intl.NumberFormat();
	// The reels list holds published reels, whose video is ready; anything else is said plainly.
	const status = $derived.by(() => {
		if (media?.state === 'ready' && media.hls) return null;
		return media?.state === 'processing' || media?.state === 'uploaded'
			? 'This reel is still processing.'
			: 'This reel cannot be shown here.';
	});

	let stage: HTMLElement | undefined = $state();
	let bar: HTMLElement | undefined = $state();
	let paused = $state(false);
	let glyph = $state<'play' | 'pause' | null>(null);
	let glyphTimer: ReturnType<typeof setTimeout> | undefined;
	let video: HTMLVideoElement | null = null;
	let alive = true;

	// The player is loaded on its own and makes its <video> later, so the frame watches for it: the
	// progress line follows its time and the tap button its paused state.
	function progress(): void {
		if (!video || !bar) return;
		const d = video.duration;
		bar.style.transform = `scaleX(${d > 0 && Number.isFinite(d) ? Math.min(1, video.currentTime / d) : 0})`;
	}
	function sync(): void {
		paused = !!video && video.paused && video.readyState > 0;
	}
	function bind(el: HTMLVideoElement): void {
		if (video === el) return;
		video = el;
		for (const type of ['timeupdate', 'loadedmetadata'] as const)
			el.addEventListener(type, progress);
		for (const type of ['play', 'pause', 'playing', 'emptied'] as const)
			el.addEventListener(type, sync);
		sync();
		progress();
	}
	onMount(() => {
		if (!stage) return;
		const find = () => {
			const el = stage?.querySelector('video');
			if (el) bind(el);
		};
		find();
		const watch = new MutationObserver(find);
		watch.observe(stage, { childList: true, subtree: true });
		return () => watch.disconnect();
	});
	onDestroy(() => {
		alive = false;
		clearTimeout(glyphTimer);
	});

	function flash(kind: 'play' | 'pause'): void {
		glyph = kind;
		clearTimeout(glyphTimer);
		glyphTimer = setTimeout(() => (glyph = null), 700);
	}

	// A tap: pause a playing video and play a paused one. Before the stream is attached (the poster
	// and its Play button) the tap presses that button instead.
	function tap(): void {
		if (!video || video.readyState === 0) {
			stage?.querySelector<HTMLButtonElement>('button.play')?.click();
			return;
		}
		if (video.paused) {
			void video.play().catch(() => {});
			flash('play');
		} else {
			video.pause();
			flash('pause');
		}
	}

	// Whether the viewer follows the author, asked once for the reel on screen: the pill shows only
	// once the answer is known, so it never says Follow to someone already followed.
	let relation = $state<'none' | 'requested' | 'following' | 'hidden' | null>(null);
	let asked = false;
	$effect(() => {
		if (!active || asked || own) return;
		asked = true;
		api<Profile>('GET', `/users/by-username/${encodeURIComponent(post.author.username)}`).then(
			(p) => {
				if (alive) relation = p.relationship === null ? 'hidden' : p.relationship.following;
			},
			() => {}
		);
	});

	let open = $state(false);
	let cut = $state(false);
	let caption: HTMLElement | undefined = $state();
	$effect(() => {
		const el = caption;
		if (!el || open) return;
		const measure = () => (cut = el.scrollHeight > el.clientHeight + 1);
		measure();
		const watch = new ResizeObserver(measure);
		watch.observe(el);
		return () => watch.disconnect();
	});

	async function remove(): Promise<void> {
		await api('DELETE', `/posts/${encodeURIComponent(post.id)}`);
	}
</script>

<article class="reel" aria-label="{label}, {position} of {total}" data-reel={post.id}>
	<div class="frame">
		<div class="stage" bind:this={stage}>
			{#if status === null}
				<LazyPlayer
					{media}
					{label}
					surface="reels"
					{active}
					{hold}
					shown={active}
					controls={false}
					{muted}
					loop
				/>
			{:else}
				<p class="status">{status}</p>
			{/if}
		</div>
		{#if status === null}
			<!-- Over the picture, under the author, the caption and the actions. -->
			<button
				class="tap"
				type="button"
				tabindex={active ? 0 : -1}
				aria-label={paused ? `Play ${label}` : `Pause ${label}`}
				onclick={tap}
			></button>
			{#if glyph}
				<span class="glyph" aria-hidden="true"><NavIcon name={glyph} filled size={44} /></span>
			{/if}
			<button
				class="sound"
				type="button"
				tabindex={active ? 0 : -1}
				aria-pressed={!muted}
				aria-label={muted ? 'Turn the sound on' : 'Turn the sound off'}
				onclick={ontogglemute}
			>
				<NavIcon name={muted ? 'mute' : 'volume'} size={22} />
			</button>
		{/if}
		<div class="scrim" aria-hidden="true"></div>
		<div class="about">
			<div class="who">
				{#if href}
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- profileHref builds the path from a checked username -->
					<a class="author" {href}>
						<Avatar user={post.author} size={32} />
						<bdi>{post.author.username}</bdi>
					</a>
				{:else}
					<span class="author"><bdi>{post.author.username}</bdi></span>
				{/if}
				{#if !own && relation === 'none'}
					{#key post.author.id}
						<span class="pill">
							<FollowButton
								userId={post.author.id}
								username={post.author.username}
								initial="none"
								optimistic={!post.author.is_private}
							/>
						</span>
					{/key}
				{/if}
			</div>
			{#if post.caption}
				<div class="caption-box">
					<p class="caption" class:open dir="auto" bind:this={caption}>{post.caption}</p>
					{#if cut && !open}
						<button class="more" type="button" onclick={() => (open = true)}>more</button>
					{/if}
				</div>
			{/if}
		</div>
		<div class="progress" aria-hidden="true"><span bind:this={bar}></span></div>
		<div class="actions">
			<span class="act">
				<LikeButton {engagement} {requestId} />
				<span class="n">{number.format(engagement.shownLikes)}</span>
			</span>
			<span class="act">
				{#if commentsHref}
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by postHref from a checked id -->
					<a class="action" href={commentsHref}>
						<NavIcon name="comment" />
						<span class="visually-hidden">Comments</span>
					</a>
				{/if}
				<span class="n">{number.format(engagement.comments)}</span>
			</span>
			<span class="act"><ShareButton postId={post.id} {requestId} /></span>
			<span class="act"><PostMenu {post} {requestId} {own} ondelete={remove} /></span>
		</div>
	</div>
</article>

<style>
	.reel {
		display: flex;
		justify-content: center;
		block-size: 100%;
		background: #000;
		color: #fff;
	}
	/* A frame of the video's own shape: the width of the screen on a phone, a 9:16 stage in the
	   middle from 768 px, with the actions beside it. */
	.frame {
		position: relative;
		inline-size: 100%;
		block-size: 100%;
		background: #000;
	}
	.stage {
		position: absolute;
		inset: 0;
	}
	/* A reel is vertical: the video covers its frame. */
	.stage :global(video) {
		object-fit: cover;
	}
	.status {
		display: grid;
		place-items: center;
		block-size: 100%;
		margin: 0;
		padding: var(--space-5);
		text-align: center;
	}
	.tap {
		position: absolute;
		inset: 0;
		z-index: 1;
		padding: 0;
		border: 0;
		background: none;
		cursor: pointer;
	}
	.tap:focus-visible {
		outline-offset: -4px;
	}
	.glyph {
		position: absolute;
		inset: 0;
		z-index: 2;
		display: grid;
		place-items: center;
		color: #fff;
		filter: drop-shadow(0 2px 10px rgb(0 0 0 / 0.5));
		pointer-events: none;
		animation: fade-out 700ms linear forwards;
	}
	@media (prefers-reduced-motion: no-preference) {
		.glyph {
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
			transform: scale(0.7);
		}
		30% {
			opacity: 1;
			transform: scale(1.1);
		}
		50% {
			transform: scale(1);
		}
		100% {
			opacity: 0;
		}
	}
	.sound {
		position: absolute;
		inset-block-start: var(--space-2);
		inset-inline-end: var(--space-2);
		z-index: 3;
		display: grid;
		place-items: center;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: var(--scrim);
		color: var(--on-scrim);
		cursor: pointer;
	}
	/* A phone: the sound control takes the last 44 px slot of the 48 px band the page draws over
	   the video (the choice, the info icon and the camera sit before it), on the band's scrim. */
	@media (max-width: 767.98px) {
		.sound {
			inset-block-start: calc(env(safe-area-inset-top) + 2px);
			inset-inline-end: var(--space-1);
			background: none;
			filter: drop-shadow(0 1px 3px rgb(0 0 0 / 0.5));
		}
	}
	/* The words stay legible over any picture: a dark gradient under the text, white on it. */
	.scrim {
		position: absolute;
		inset-inline: 0;
		inset-block-end: 0;
		block-size: 46%;
		background: linear-gradient(to top, rgb(0 0 0 / 0.72), rgb(0 0 0 / 0.38) 55%, transparent);
		pointer-events: none;
	}
	.about {
		position: absolute;
		inset-inline: 0;
		inset-block-end: 0;
		z-index: 2;
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		padding: 0 calc(var(--touch) + var(--space-4)) var(--space-4) var(--space-3);
		pointer-events: none;
	}
	.about > * {
		pointer-events: auto;
	}
	.who {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-inline-size: 0;
	}
	.author {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: var(--touch);
		min-inline-size: 0;
		color: #fff;
		font-weight: 600;
		text-decoration: none;
		overflow-wrap: anywhere;
	}
	.pill :global(.follow-button) {
		min-inline-size: 0;
		min-block-size: 30px;
		padding: 0 var(--space-3);
		border: 1px solid #fff;
		border-radius: var(--radius-sm);
		background: transparent;
		color: #fff;
		font-size: var(--text-chrome);
	}
	.pill :global(.follow-button.active) {
		background: rgb(255 255 255 / 0.2);
	}
	.caption-box {
		position: relative;
		display: flex;
		align-items: baseline;
		gap: var(--space-1);
		color: #fff;
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
		text-shadow: 0 1px 2px rgb(0 0 0 / 0.5);
	}
	.caption {
		display: -webkit-box;
		flex: 1 1 auto;
		min-inline-size: 0;
		margin: 0;
		overflow: hidden;
		overflow-wrap: anywhere;
		white-space: pre-line;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 1;
		line-clamp: 1;
	}
	.caption.open {
		display: block;
		max-block-size: 30dvh;
		overflow-y: auto;
	}
	/* After the clamped line, on no chip, so it never covers a letter. The button itself is 44 px
	   tall, its padding made good by an equal negative margin: the word stays where it was. */
	.more {
		flex: none;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 13px 8px;
		margin: -13px -8px;
		border: 0;
		background: none;
		color: rgb(255 255 255 / 0.7);
		font: inherit;
		font-size: 0.875rem;
		font-weight: 600;
		line-height: var(--leading-chrome);
		cursor: pointer;
	}
	.progress {
		position: absolute;
		inset-inline: 0;
		inset-block-end: 0;
		z-index: 3;
		block-size: 2px;
		background: rgb(255 255 255 / 0.3);
	}
	.progress span {
		display: block;
		block-size: 100%;
		background: #fff;
		transform: scaleX(0);
		transform-origin: left;
	}
	.progress span:dir(rtl) {
		transform-origin: right;
	}
	.actions {
		position: absolute;
		inset-inline-end: var(--space-1);
		inset-block-end: var(--space-5);
		z-index: 3;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 20px;
		color: #fff;
	}
	.actions :global(.icon) {
		inline-size: 28px;
		block-size: 28px;
	}
	.act {
		display: flex;
		flex-direction: column;
		align-items: center;
	}
	.n {
		font-size: 0.75rem;
		font-weight: 600;
		line-height: 1;
		text-shadow: 0 1px 2px rgb(0 0 0 / 0.5);
	}
	.actions :global(.action),
	.actions :global(.dots) {
		display: inline-grid;
		place-items: center;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: none;
		color: inherit;
		cursor: pointer;
		filter: drop-shadow(0 1px 3px rgb(0 0 0 / 0.5));
	}
	.actions :global(.like.on) {
		color: var(--like);
	}
	/* The "Link copied" sentence is for assistive technology here; the column has no room for it. */
	.actions :global(.said) {
		position: absolute;
		inline-size: 1px;
		block-size: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	@media (min-width: 768px) {
		.reel {
			background: var(--bg);
			color: var(--text);
		}
		.frame {
			inline-size: auto;
			max-inline-size: var(--stage-w, calc(100% - 256px));
			aspect-ratio: 9 / 16;
			border-radius: var(--radius);
			overflow: visible;
		}
		.stage {
			border-radius: var(--radius);
			overflow: hidden;
		}
		.scrim {
			border-end-start-radius: var(--radius);
			border-end-end-radius: var(--radius);
		}
		.progress {
			border-end-start-radius: var(--radius);
			border-end-end-radius: var(--radius);
			overflow: hidden;
		}
		.about {
			padding-inline-end: var(--space-4);
		}
		.actions {
			inset-inline-end: auto;
			inset-inline-start: calc(100% + 16px);
			inset-block-end: 0;
			color: var(--text);
		}
		.actions :global(.action),
		.actions :global(.dots) {
			filter: none;
		}
		.n {
			text-shadow: none;
		}
	}
</style>
