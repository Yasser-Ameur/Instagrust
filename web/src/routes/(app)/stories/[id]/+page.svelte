<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { api } from '#lib/api/client.ts';
	import type { PostView } from '#lib/api/types.ts';
	import Avatar from '#lib/components/Avatar.svelte';
	import LazyPlayer from '#lib/components/LazyPlayer.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import ThumbHashImage from '#lib/components/ThumbHashImage.svelte';
	import { profileHref } from '#lib/feed/links.ts';
	import { feedMessage } from '#lib/feed/messages.ts';
	import NotFound from '#lib/feed/NotFound.svelte';
	import { currentTime, postTime } from '#lib/post_time.svelte.ts';
	import { setSoundOn, soundOn } from '#lib/player/sound.ts';
	import { PHOTO_MS } from '#lib/player/story_clock.ts';
	import { storyPress } from '#lib/player/story_press.ts';
	import { keepSpot, reloadOf, takeSpot } from '#lib/player/story_spot.ts';
	import { StoryViewer } from '#lib/player/story_viewer.svelte.ts';

	// One user's stories (DESIGN 4.4.3: GET /users/{user_id}/stories, oldest first), one at a time
	// the full height of the screen. A photo shows for five seconds from the moment it has loaded
	// and a video to its end, then the next story comes. Previous, Pause, Sound and Next are visible
	// buttons drawn by this page; a video shows none of the browser's own controls, so nothing sits
	// over them. A tap on the left third goes back and anywhere else forward, a press held on the
	// story pauses it until let go, the arrow keys and the space bar do the same as the buttons, and
	// Close goes back to the tray. With reduced motion the progress bars do not run and a video
	// waits for its Play button; the stories still move on, and Pause stops them. A video the
	// browser refuses to play waits on its Play button, the stories paused. A photo that does not
	// load, or a story that expired or was taken down while it was open, says so and waits for Next.
	//
	// On a phone the viewer is the whole screen, over the bars of the app: the progress bars run
	// along the top, then who posted and how long ago, and Close at the end of that row; a drag down
	// closes it. From 768 px it is a 9:16 stage in the middle of a near black screen.

	const viewer = new StoryViewer({
		fetch: async (userId, signal) => {
			let date = NaN;
			const stories = await api<PostView[]>(
				'GET',
				`/users/${encodeURIComponent(userId)}/stories`,
				undefined,
				{ signal, headers: (h) => (date = Date.parse(h.get('Date') ?? '')) }
			);
			return { stories, serverNow: Number.isNaN(date) ? null : date };
		},
		now: () => performance.now()
	});
	let sound = $state(soundOn());
	let again: HTMLButtonElement | undefined = $state();
	let steps: HTMLElement | undefined = $state();

	const id = $derived(page.params.id ?? '');
	const stories = $derived(viewer.stories);
	const current = $derived(viewer.current);
	const story = $derived(viewer.story);
	const media = $derived(story?.media[0] ?? null);
	const author = $derived(stories[0]?.author ?? null);
	const authorHref = $derived(author ? profileHref(author.username) : null);
	const when = $derived(
		story ? postTime(story.published_at ?? story.created_at, currentTime()) : null
	);
	const durationMs = $derived(
		media?.kind === 'video' ? Math.max(1000, media.duration_ms ?? PHOTO_MS) : PHOTO_MS
	);

	function show(index: number): void {
		const moved = viewer.show(index);
		// Focus follows the end: on Watch again, so a keyboard or a screen reader is not lost; and
		// back on the first step button when the stories start again.
		if (moved === 'end') void tick().then(() => again?.focus());
		else if (moved === 'restart')
			void tick().then(() => steps?.querySelector<HTMLElement>('button:enabled')?.focus());
	}

	function toggleSound(): void {
		sound = !sound;
		setSoundOn(sound);
	}

	function onkeydown(event: KeyboardEvent): void {
		if (!viewer.loaded || event.altKey || event.ctrlKey || event.metaKey) return;
		const target = event.target as HTMLElement | null;
		if (target?.closest('input, textarea, select, button, a, video')) return;
		const rtl = document.documentElement.dir === 'rtl';
		if (event.key === 'ArrowRight') show(current + (rtl ? -1 : 1));
		else if (event.key === 'ArrowLeft') show(current + (rtl ? 1 : -1));
		else if (event.key === ' ') viewer.togglePause();
		else return;
		event.preventDefault();
	}

	// A press on the story: taps and holds (story_press.ts), on the frame of the story shown.
	let frame: HTMLElement | undefined = $state();
	const pressOn = storyPress(
		viewer,
		() => document.documentElement.dir === 'rtl',
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path
		() => void goto('/stories')
	);
	$effect(() => (frame ? pressOn(frame) : undefined));

	// A full page load of this page comes back to the story shown (story_spot.ts).
	const session = () => sessionStorage;
	$effect(() => {
		const userId = id;
		untrack(() => {
			const path = location.pathname;
			const at = takeSpot(session, path, reloadOf(performance.getEntriesByType('navigation')));
			void viewer.load(userId, at);
		});
	});
	$effect(() => {
		const keep = () => keepSpot(session, location.pathname, viewer.current);
		addEventListener('pagehide', keep);
		return () => removeEventListener('pagehide', keep);
	});

	onDestroy(() => viewer.destroy());
</script>

<svelte:window {onkeydown} />

<svelte:head>
	<title>{author ? `Stories of ${author.username}` : 'Stories'} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if viewer.notFound}
	<NotFound />
{:else}
	<section class="viewer" aria-labelledby="story-title">
		<!-- The brand in the corner of a wide screen; a phone has the story and nothing around it. -->
		<a class="corner" href={resolve('/(app)')}>
			<svg viewBox="0 0 512 512" aria-hidden="true">
				<linearGradient id="mark-story" x1="0" y1="1" x2="1" y2="0">
					<stop offset="0" stop-color="#ffa62b" />
					<stop offset="0.5" stop-color="#f7620a" />
					<stop offset="1" stop-color="#d42e08" />
				</linearGradient>
				<rect width="512" height="512" rx="118" fill="url(#mark-story)" />
				<g fill="none" stroke="#ffffff">
					<rect x="101" y="101" width="310" height="310" rx="86" stroke-width="31" />
					<circle cx="256" cy="256" r="72" stroke-width="31" />
				</g>
				<circle cx="347" cy="165" r="20" fill="#ffffff" />
			</svg>
			<span>{__PRODUCT_NAME__}</span>
		</a>
		<div class="stage">
			<div class="top">
				<h1 id="story-title">
					<span class="visually-hidden">{author ? 'Stories of ' : 'Stories'}</span>
					{#if author && authorHref}
						<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- profileHref builds the path from a checked username -->
						<a class="who" href={authorHref}>
							<Avatar user={author} size={32} />
							<bdi>{author.username}</bdi>
						</a>
					{/if}
					{#if when}<time datetime={when.datetime} title={when.title}>{when.text}</time>{/if}
				</h1>
				{#if story && media && !viewer.failure && viewer.loaded && !viewer.finished}
					<button
						type="button"
						class="tool"
						aria-label={viewer.paused ? 'Play stories' : 'Pause stories'}
						aria-pressed={viewer.paused}
						onclick={() => viewer.togglePause()}
					>
						<NavIcon name={viewer.paused ? 'play' : 'pause'} filled={viewer.paused} />
					</button>
					{#if media.kind === 'video'}
						<button
							type="button"
							class="tool sound"
							aria-label="Sound"
							aria-pressed={sound}
							onclick={toggleSound}
						>
							<NavIcon name={sound ? 'volume' : 'mute'} />
						</button>
					{/if}
				{/if}
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
				<a class="close" href="/stories" aria-label="Close"><NavIcon name="close" /></a>
			</div>
			{#if viewer.failure}
				<div class="note" role="alert">
					<p>{feedMessage('feed', viewer.failure)}</p>
					<button type="button" onclick={() => viewer.load(id)}>Try again</button>
				</div>
			{:else if !viewer.loaded}
				<p class="note" role="status">Loading</p>
			{:else if stories.length === 0}
				<div class="note">
					<p>There are no stories to show.</p>
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
					<a href="/stories">Back to stories</a>
				</div>
			{:else if viewer.finished}
				<div class="note">
					<p>You have seen every story here.</p>
					<button type="button" bind:this={again} onclick={() => show(0)}>Watch again</button>
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
					<a href="/stories">Back to stories</a>
				</div>
			{:else if story && media}
				<ol class="bars" aria-hidden="true">
					{#each stories as s, i (s.id)}
						<li class:done={i < current}>
							{#if i === current && (media.kind === 'video' || viewer.photoReady)}
								<span
									class="fill"
									class:still={viewer.stopped}
									style:animation-duration="{durationMs}ms"
								></span>
							{/if}
						</li>
					{/each}
				</ol>
				<p class="visually-hidden" aria-live="polite">Story {current + 1} of {stories.length}</p>
				{#key story.id}
					<!-- Taps and holds are a pointer's shortcut: every one has a visible button below. -->
					<div class="frame" role="presentation" bind:this={frame}>
						{#if viewer.note}
							<p class="note" role="status">{viewer.note}</p>
						{:else if media.kind === 'video' && media.state === 'ready' && media.hls}
							<LazyPlayer
								{media}
								label="Story {current + 1} of {stories.length}"
								surface="reels"
								active={!viewer.stopped}
								hold
								controls={false}
								muted={!sound}
								onended={() => show(current + 1)}
								onsoundrefused={() => (sound = false)}
								onrefused={() => viewer.setPaused(true)}
								onstarted={() => viewer.setPaused(false)}
								onfailed={() => viewer.videoFailed()}
							/>
						{:else if media.kind === 'image' && media.renditions.length > 0 && !viewer.photoFailed}
							<div
								class="photo"
								style:aspect-ratio="{media.width ?? 9} / {media.height ?? 16}"
								onloadcapture={() => viewer.photoLoaded()}
								onerrorcapture={() => viewer.photoFailedToLoad()}
							>
								<ThumbHashImage
									image={{
										thumbhash: media.thumbhash ?? '',
										width: media.width ?? 1,
										height: media.height ?? 1,
										renditions: media.renditions
									}}
									alt="Story {current + 1} of {stories.length}"
									sizes="(min-width: 640px) 600px, 100vw"
									eager
								/>
							</div>
						{:else if viewer.photoFailed}
							<p class="note" role="status">This photo could not be loaded. Use Next to go on.</p>
						{:else}
							<p class="note">This story cannot be shown here.</p>
						{/if}
						{#if story.caption}
							<p class="caption" dir="auto">{story.caption}</p>
						{/if}
					</div>
				{/key}
				<!-- Previous and Next stay in the tab order: a phone shows them only when focused, a wider
				     screen draws them as round buttons beside the stage. -->
				<div class="steps" bind:this={steps}>
					<button
						type="button"
						class="step prev"
						aria-label="Previous story"
						disabled={current === 0}
						onclick={() => show(current - 1)}
					>
						<NavIcon name="back" size={16} />
					</button>
					<button
						type="button"
						class="step next"
						aria-label="Next story"
						onclick={() => show(current + 1)}
					>
						<NavIcon name="chevron" size={16} />
					</button>
				</div>
			{/if}
		</div>
	</section>
{/if}

<style>
	/* Over the whole screen, the bars of the app under it: a phone shows nothing but the story. The
	   bars, the sidebar and the rail are hidden, not only covered, so the keyboard cannot reach
	   what is out of sight. */
	.viewer {
		--stage-w: 100vw;
		position: fixed;
		inset: 0;
		z-index: 8;
		display: grid;
		background: #000;
		color: #fff;
	}
	:global(.app:has(.viewer) :is(.bar, .tabs, aside, footer)) {
		visibility: hidden;
	}
	.stage {
		position: relative;
		display: grid;
		min-block-size: 0;
		overflow: hidden;
		background: #000;
		color: #fff;
	}
	/* Who posted it, from when, and Close, under the progress bars, over a soft shade. */
	.top {
		position: absolute;
		inset-inline: 0;
		inset-block-start: 0;
		z-index: 2;
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		padding: calc(env(safe-area-inset-top) + 14px) var(--space-2) var(--space-5) var(--space-3);
		background: linear-gradient(rgb(0 0 0 / 0.5), transparent);
		pointer-events: none;
	}
	.top > * {
		pointer-events: auto;
	}
	h1 {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-inline-size: 0;
		margin: 0;
		overflow: hidden;
		font-size: var(--text-chrome);
		font-weight: 400;
		line-height: var(--leading-chrome);
		white-space: nowrap;
	}
	.who {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: var(--touch);
		min-inline-size: 0;
		color: #fff;
		font-weight: 600;
		text-decoration: none;
	}
	.who bdi {
		overflow: hidden;
		text-overflow: ellipsis;
	}
	h1 time {
		flex: none;
		color: rgb(255 255 255 / 0.8);
		font-size: var(--text-meta);
	}
	.close {
		display: inline-grid;
		place-items: center;
		flex: none;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		color: #fff;
		filter: drop-shadow(0 0 2px rgb(0 0 0 / 0.5));
	}
	/* From 768 px: a 9:16 stage in the middle, on a near black screen. */
	@media (min-width: 768px) {
		.viewer {
			/* Room for a 32 px button and its 16 px gap on each side of the stage. */
			--stage-w: min(calc(100vw - 112px), calc((100dvh - 32px) * 9 / 16));
			place-items: center;
			background: #0a0a0a;
		}
		.stage {
			inline-size: var(--stage-w);
			block-size: calc(100dvh - 32px);
			border-radius: var(--radius);
		}
	}
	.frame {
		position: relative;
		touch-action: manipulation;
		user-select: none;
		-webkit-touch-callout: none;
		display: grid;
		place-items: center;
		min-block-size: 0;
		block-size: 100%;
	}
	.photo {
		max-inline-size: 100%;
		max-block-size: 100%;
		block-size: 100%;
		overflow: hidden;
	}
	.caption {
		position: absolute;
		inset-inline: 0;
		inset-block-end: calc(var(--space-4) + env(safe-area-inset-bottom));
		margin: 0;
		padding: var(--space-2) var(--space-3);
		background: var(--scrim);
		color: var(--on-scrim);
		overflow-wrap: anywhere;
	}
	.note {
		display: grid;
		place-content: center;
		justify-items: center;
		gap: var(--space-3);
		margin: 0;
		padding: var(--space-5);
		text-align: center;
	}
	.note p {
		margin: 0;
	}
	.note a {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		color: #fff;
	}
	.bars {
		position: absolute;
		inset-block-start: calc(env(safe-area-inset-top) + var(--space-2));
		inset-inline: var(--space-2);
		z-index: 3;
		display: flex;
		gap: 4px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.bars li {
		flex: 1;
		block-size: 3px;
		border-radius: 2px;
		background: rgb(255 255 255 / 0.35);
		overflow: hidden;
	}
	.bars li.done {
		background: #fff;
	}
	.fill {
		display: block;
		block-size: 100%;
		background: #fff;
		transform-origin: left;
		animation: fill linear forwards;
	}
	.bars:dir(rtl) .fill {
		transform-origin: right;
	}
	.fill.still {
		animation-play-state: paused;
	}
	@keyframes fill {
		from {
			transform: scaleX(0);
		}
		to {
			transform: scaleX(1);
		}
	}
	/* Reduced motion: the bar of the story on screen stays empty instead of running. */
	@media (prefers-reduced-motion: reduce) {
		.fill {
			animation: none;
			transform: scaleX(0);
		}
	}
	.steps {
		display: contents;
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid #fff;
		border-radius: var(--radius-sm);
		background: transparent;
		color: #fff;
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	/* Pause and sound: 24 px white icons in the top row, a 44 px hit area, no disc. */
	.tool {
		display: inline-grid;
		place-items: center;
		flex: none;
		padding: 0;
		border: 0;
		background: none;
		filter: drop-shadow(0 0 2px rgb(0 0 0 / 0.5));
	}
	/* Previous and Next on a phone: out of sight until the keyboard reaches them, then at the edge. */
	.step {
		position: fixed;
		inset-block-start: 50%;
		translate: 0 -50%;
		z-index: 9;
		display: grid;
		place-items: center;
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: rgb(255 255 255 / 0.85);
		color: #111111;
		clip-path: inset(50%);
		overflow: hidden;
		inline-size: 1px;
		block-size: 1px;
		min-inline-size: 0;
		min-block-size: 0;
	}
	.step:focus-visible {
		clip-path: none;
		overflow: visible;
		inline-size: var(--touch);
		block-size: var(--touch);
	}
	.prev {
		inset-inline-start: var(--space-2);
	}
	.next {
		inset-inline-end: var(--space-2);
	}
	.step:disabled {
		opacity: 0.4;
		cursor: default;
	}
	.step:dir(rtl) :global(.icon) {
		scale: -1 1;
	}
	/* From 768 px they are 32 px circles 16 px outside the stage, at its middle, and always shown. */
	@media (min-width: 768px) {
		.step,
		.step:focus-visible {
			clip-path: none;
			overflow: visible;
			inline-size: 32px;
			block-size: 32px;
		}
		.step::after {
			content: '';
			position: absolute;
			inset: -6px;
		}
		.prev {
			inset-inline-start: calc(50% - var(--stage-w) / 2 - 48px);
		}
		.next {
			inset-inline-end: calc(50% - var(--stage-w) / 2 - 48px);
		}
		.close {
			position: fixed;
			inset-block-start: var(--space-4);
			inset-inline-end: var(--space-4);
			z-index: 9;
		}
		.corner {
			position: fixed;
			inset-block-start: var(--space-2);
			inset-inline-start: var(--space-4);
			z-index: 9;
			align-items: center;
			gap: var(--space-2);
			min-block-size: var(--touch);
			min-inline-size: var(--touch);
			color: #fff;
			font-size: var(--text-lg);
			font-weight: 700;
			text-decoration: none;
		}
		.corner svg {
			inline-size: 24px;
			block-size: 24px;
		}
	}
	/* A phone: nothing around the story. */
	.corner {
		display: none;
	}
	@media (min-width: 768px) {
		.corner {
			display: inline-flex;
		}
	}
	/* Between 768 and 1024 px the stage is wider than the gutter beside it, so the corner keeps
	   the mark and gives the name to screen readers only. */
	@media (min-width: 768px) and (max-width: 1023.98px) {
		.corner span {
			position: absolute;
			inline-size: 1px;
			block-size: 1px;
			overflow: hidden;
			clip-path: inset(50%);
			white-space: nowrap;
		}
	}
</style>
