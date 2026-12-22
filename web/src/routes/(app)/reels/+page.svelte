<script lang="ts">
	import { onDestroy, onMount, untrack, type Component } from 'svelte';
	import { me, setMe } from '#lib/auth/session.svelte.ts';
	import ModeSwitch from '#lib/components/ModeSwitch.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import ReelPlayer from '#lib/components/ReelPlayer.svelte';
	import { feedMessage } from '#lib/feed/messages.ts';
	import { modeChoice } from '#lib/feed/mode_choice.svelte.ts';
	import {
		allowedMode,
		claimIntro,
		introDue,
		rankedAllowed,
		rankedOffered,
		storedMode,
		type Mode
	} from '#lib/feed/modes.ts';
	import { ReelsFeed } from '#lib/feed/reels.svelte.ts';
	import { keptMeta } from '#lib/meta.ts';
	import { mediaUrl } from '#lib/player/hls.ts';
	import { holdsPlayer } from '#lib/player/lifecycle.ts';
	import { Preloader, pagePlan, preloadWindow } from '#lib/player/preload.ts';

	// The reels surface (DESIGN 4.4.3: GET /feed/reels, ten at a time): one reel the full height of
	// the screen between the header and the phone bar, snapped in place, the one on screen playing
	// muted. A swipe or a wheel moves between reels, and so do the visible Previous and Next
	// buttons and the arrow keys in the list; they scroll the list alone, never the page. Only the
	// reel on screen and its neighbours hold a player (lifecycle.ts). The next two reels are fetched
	// ahead as their player will ask for them (DESIGN 4.9.6, preload.ts). The next page is asked
	// for three reels before the end.
	//
	// Above the list, the mode switch (PRD R26): Ranked and Popular while ranked is offered (an
	// adult, and GET /meta says the server serves it), else Popular alone. The list and its modes
	// are in reels.svelte.ts; a switch starts it again in the chosen mode, from the top, and saves
	// the choice with PATCH /me (mode_choice.svelte.ts). The first page served ranked opens the
	// ranked explanation once.

	const AHEAD_OF_END = 3;

	// Until GET /meta has answered, ranked is not offered; a page served ranked was allowed.
	let rankedOn = $state(rankedOffered(me.value, keptMeta()));
	const choice = modeChoice('reels', me.value, undefined, (m) => setMe(m));
	const reels = new ReelsFeed(
		() => rankedAllowed(me.value),
		() => (choice.refused = true),
		undefined,
		() => choice.fallback()
	);
	const offered = $derived(rankedOn || reels.served === 'ranked');
	// The mode served, or asked for before the first page answers, else the saved default.
	const mode: Mode = $derived(
		allowedMode('reels', offered, reels.mode ?? storedMode('reels', me.value, offered))
	);
	let Intro: Component<{ onclose: () => void }> | null = $state(null);
	let introAsked = false;
	let alive = true;

	// The sound is the page's: muted until the viewer turns it on, for every reel.
	let muted = $state(true);
	let current = $state(0);
	let list: HTMLElement | undefined = $state();
	// On a phone the mode choice is two text tabs over the video; wider, the pill above the stage.
	const PHONE = '(max-width: 767.98px)';
	let phone = $state(typeof matchMedia === 'function' && matchMedia(PHONE).matches);
	let stopPhone = () => {};
	let seen: IntersectionObserver | null = null;
	const preloader = new Preloader({
		plan: typeof document === 'undefined' ? 'none' : pagePlan(),
		fetch: (url, init) => fetch(url, init),
		image: (url) => void (new Image().src = url),
		viewportWidth: () => window.innerWidth
	});

	// A choice of mode is saved; another mode than the one shown starts the list again in it.
	function choose(next: Mode): void {
		const m = allowedMode('reels', offered, next);
		if (choice.pick(m, mode)) reels.switchTo(m);
	}

	// Every new start of the list shows it from its first reel, once emptied and again once its
	// first page is in. A smooth step to the next reel still running then goes on over the new
	// reels for a frame, so the list is put back on its top after the next frame too.
	let topOf = -1;
	$effect(() => {
		const generation = reels.generation;
		const count = reels.items.length;
		untrack(() => {
			if (count > 0 && topOf === generation) return;
			if (count > 0) topOf = generation;
			current = 0;
			list?.scrollTo({ top: 0 });
			requestAnimationFrame(() =>
				requestAnimationFrame(() => {
					if (topOf === generation) list?.scrollTo({ top: 0 });
				})
			);
		});
	});

	// The explanation, once the list in front of the user is served ranked.
	$effect(() => {
		if (introAsked || !introDue(me.value, reels.served)) return;
		introAsked = true;
		import('#lib/components/RankedIntro.svelte').then(
			(m) => {
				if (alive && claimIntro(me.value, reels.served)) Intro = m.default;
			},
			() => (introAsked = false)
		);
	});

	// Scrolls the list to the reel `delta` away; the document itself never moves.
	function go(delta: number): void {
		const target = list?.querySelectorAll<HTMLElement>('[data-index]')[current + delta];
		if (!list || !target) return;
		const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
		list.scrollTo({ top: target.offsetTop, behavior: reduce ? 'auto' : 'smooth' });
	}

	// Every cell is watched once it is in the list (watching one twice changes nothing), and the
	// observer lets go of all of them with the page.
	$effect(() => {
		void reels.items.length;
		for (const node of list?.querySelectorAll<HTMLElement>('[data-index]') ?? [])
			seen?.observe(node);
	});

	$effect(() => {
		const at = current;
		const all = reels.items;
		const ahead = preloadWindow(at, all.length).map((i) => ({
			key: all[i].post.id,
			hls: mediaUrl(all[i].post.media[0]?.hls),
			poster: mediaUrl(all[i].post.media[0]?.poster?.url)
		}));
		untrack(() => {
			void preloader.keep(ahead);
			if (!reels.failure && at >= all.length - AHEAD_OF_END) void reels.more();
		});
	});

	onMount(() => {
		const query = matchMedia(PHONE);
		const onQuery = () => (phone = query.matches);
		query.addEventListener('change', onQuery);
		stopPhone = () => query.removeEventListener('change', onQuery);
		onQuery();
		void rankedAllowed(me.value).then((on) => {
			if (alive) rankedOn = on;
		});
		seen = new IntersectionObserver(
			(entries) => {
				for (const e of entries) {
					if (e.intersectionRatio >= 0.6) current = Number((e.target as HTMLElement).dataset.index);
				}
			},
			{ root: list, threshold: [0, 0.6] }
		);
		for (const node of list?.querySelectorAll<HTMLElement>('[data-index]') ?? [])
			seen.observe(node);
	});

	onDestroy(() => {
		alive = false;
		stopPhone();
		reels.abort();
		seen?.disconnect();
		preloader.stop();
	});
</script>

<svelte:head>
	<title>Reels · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="reels" aria-labelledby="reels-title">
	<h1 id="reels-title" class="visually-hidden">Reels</h1>
	<div class="modes-row">
		<ModeSwitch
			surface="reels"
			{mode}
			ranked={offered}
			variant={phone ? 'tabs' : 'pill'}
			onchoose={choose}
			notice={choice.notice}
			onretry={() => choice.save.retry()}
			ondismiss={() => choice.dismiss()}
		/>
		<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
		<a class="new" href="/new/capture?kind=reel">
			<NavIcon name="camera" />
			<span class="visually-hidden">New reel</span>
		</a>
	</div>

	<div class="stage">
		<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
		<!-- The list takes focus so the arrow keys and Page Up and Down move between reels. -->
		<div class="list" tabindex="0" role="region" aria-label="Reels list" bind:this={list}>
			<!-- Each reel keeps its page's request id (reel.requestId) for the reports and actions the
			     player does not send yet. -->
			{#each reels.items as reel, i (reel.post.id)}
				<div class="cell" data-index={i}>
					<ReelPlayer
						post={reel.post}
						requestId={reel.requestId}
						active={i === current}
						hold={holdsPlayer(i, current)}
						position={i + 1}
						total={reels.items.length}
						{muted}
						ontogglemute={() => (muted = !muted)}
					/>
				</div>
			{/each}
			{#if reels.failure}
				<div class="cell note" role="alert">
					<p>{feedMessage('feed', reels.failure)}</p>
					<button type="button" onclick={() => reels.more()}>Try again</button>
				</div>
			{:else if reels.ended && reels.items.length === 0}
				<div class="cell note">
					<p>No reels yet.</p>
				</div>
			{:else if reels.ended}
				<p class="end">You have seen every reel.</p>
			{:else if reels.items.length === 0}
				<div class="cell note"><p role="status">Loading</p></div>
			{/if}
		</div>
		{#if reels.items.length > 1}
			<div class="steps">
				<button
					type="button"
					aria-label="Previous reel"
					disabled={current === 0}
					onclick={() => go(-1)}
				>
					<NavIcon name="up" />
				</button>
				<button
					type="button"
					aria-label="Next reel"
					disabled={current >= reels.items.length - 1}
					onclick={() => go(1)}
				>
					<NavIcon name="down" />
				</button>
			</div>
		{/if}
	</div>
</section>

{#if Intro}
	<Intro onclose={() => (Intro = null)} />
{/if}

<style>
	/* The list fills the screen below the header and its slim mode row; on a phone it also ends
	   above the bar. The page's own top padding is taken back so nothing sits above it. */
	.reels {
		/* The switch: a 32 px control centred in a row of the touch height. */
		--modes-row: var(--touch);
		--room: calc(100dvh - var(--header) - var(--modes-row));
		margin-block-start: calc(-1 * var(--space-5));
	}
	/* One row: the switch and the camera never wrap, so the list's height holds. */
	.modes-row {
		display: flex;
		align-items: center;
		block-size: var(--modes-row);
		overflow: hidden;
	}
	/* A phone: the video runs from the top of the screen to the tab bar, and the choice, the info
	   icon and the camera sit over it in a 48 px band on a scrim. */
	@media (max-width: 767.98px) {
		.reels {
			position: relative;
			margin-block-start: 0;
			--room: calc(100dvh - var(--tabbar) - env(safe-area-inset-bottom));
		}
		.modes-row {
			position: absolute;
			inset-block-start: 0;
			inset-inline: 0;
			z-index: 3;
			block-size: calc(var(--topbar) + env(safe-area-inset-top));
			padding-block-start: env(safe-area-inset-top);
			background: linear-gradient(rgb(0 0 0 / 0.45), transparent);
			overflow: visible;
			color: var(--on-scrim);
		}
		/* The camera sits before the sound slot (a reel's own 44 px control at the band's end), so
		   no two controls share a place. */
		.modes-row .new {
			margin-inline-end: calc(var(--touch) + var(--space-1) * 2);
			color: var(--on-scrim);
		}
	}
	.modes-row :global(.modes) {
		flex: 1;
		min-inline-size: 0;
	}
	.new {
		display: inline-grid;
		place-items: center;
		flex: none;
		inline-size: var(--touch);
		block-size: var(--touch);
		margin-inline-end: var(--space-1);
		color: var(--text);
	}
	.stage {
		position: relative;
	}
	/* The list is the containing block of its cells, so a cell's offsetTop is its scroll top. */
	.list {
		position: relative;
		block-size: var(--room);
		overflow-y: auto;
		overscroll-behavior-y: contain;
		scroll-snap-type: y mandatory;
		scrollbar-width: none;
		background: #000;
	}
	.list:focus-visible {
		outline-offset: -2px;
	}
	.cell {
		block-size: 100%;
		scroll-snap-align: start;
		scroll-snap-stop: always;
	}
	.note {
		display: grid;
		place-content: center;
		gap: var(--space-3);
		padding: var(--space-5);
		color: #fff;
		text-align: center;
	}
	.note p,
	.end {
		margin: 0;
	}
	.end {
		padding: var(--space-5);
		color: #fff;
		text-align: center;
		scroll-snap-align: end;
	}
	.note button {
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
	/* Up and down for a pointer: on a phone the list is swiped. */
	.steps {
		position: absolute;
		inset-inline-end: var(--space-4);
		inset-block-start: 50%;
		translate: 0 -50%;
		display: none;
		flex-direction: column;
		gap: var(--space-2);
	}
	.steps button {
		display: grid;
		place-items: center;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: var(--placeholder);
		color: var(--text);
		cursor: pointer;
	}
	.steps button:disabled {
		opacity: 0.4;
		cursor: default;
	}
	@media (min-width: 768px) {
		/* The stage is the shorter of 9:16 of the room and what is left of the list after the column
		   and the buttons on both sides (the stage stays centred): 16 px, the 44 px action column,
		   24 px, the 44 px buttons. */
		.reels {
			--stage-w: min(calc(100% - 256px), calc(var(--room) * 9 / 16));
		}
		.list {
			background: var(--bg);
		}
		.steps {
			display: flex;
			inset-inline-end: auto;
			inset-inline-start: calc(50% + var(--stage-w) / 2 + 16px + var(--touch) + 24px);
		}
		.end,
		.note {
			color: var(--text);
		}
		.note button {
			border-color: var(--border);
			color: var(--text);
		}
	}
</style>
