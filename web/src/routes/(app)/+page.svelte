<script module lang="ts">
	import { api } from '#lib/api/client.ts';
	import type { StoryTrayEntry } from '#lib/api/types.ts';
	import type { FeedStore } from '#lib/feed/store.ts';

	// The spacer's height outlives the page, per feed, so the way back finds the posts where they
	// were even when pages above had been dropped.
	const keptSpacer = new WeakMap<FeedStore, number>();
	// So does the story tray of the visit, so the way back shows it at once.
	const keptTray = new WeakMap<FeedStore, StoryTrayEntry[]>();

	// The story tray: only entries naming a user with a story. A failure, a 404 included, is an
	// empty tray: the row then holds the viewer's own tile alone, and stories are not the feed.
	async function loadTray(feed: FeedStore): Promise<StoryTrayEntry[]> {
		let entries: StoryTrayEntry[] = [];
		try {
			const answer = await api<StoryTrayEntry[]>('GET', '/stories/tray');
			if (Array.isArray(answer))
				entries = answer.filter((e) => typeof e?.user?.id === 'string' && e.story_count > 0);
		} catch {
			// Nothing to show.
		}
		keptTray.set(feed, entries);
		return entries;
	}
</script>

<script lang="ts">
	import { onDestroy, onMount, tick, type Component } from 'svelte';
	import { afterNavigate, beforeNavigate } from '$app/navigation';
	import { resolve } from '$app/paths';
	import type { UserBrief } from '#lib/api/types.ts';
	import { me, setMe } from '#lib/auth/session.svelte.ts';
	import FeedSkeleton from '#lib/components/FeedSkeleton.svelte';
	import ModeSwitch from '#lib/components/ModeSwitch.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import PostCard from '#lib/components/PostCard.svelte';
	import StoriesStrip from '#lib/components/StoriesStrip.svelte';
	import {
		anchorShift,
		captureAnchor,
		captureFooter,
		leadingHeight,
		restoreAnchor,
		restoreFooter,
		watchFooter
	} from '#lib/feed/anchor.ts';
	import { MOUNT_STEP, MountBatcher, windowStart } from '#lib/feed/batch.ts';
	import {
		homeFeed,
		homeMode,
		homeServed,
		switchHomeMode,
		takeFellBack,
		takeRefused
	} from '#lib/feed/home.ts';
	import { onHomeTap } from '#lib/feed/home-tap.ts';
	import { isSeen, readSeen } from '#lib/feed/seen_stories.ts';
	import { watchPull } from '#lib/feed/pull_refresh.ts';
	import { feedMessage } from '#lib/feed/messages.ts';
	import { modeChoice } from '#lib/feed/mode_choice.svelte.ts';
	import {
		MODE_LABEL,
		TERMS_FEED_HREF,
		modeOptions,
		allowedMode,
		claimIntro,
		introDue,
		rankedAllowed,
		rankedOffered,
		storedMode,
		type Mode
	} from '#lib/feed/modes.ts';
	import {
		createAnnouncer,
		type FeedSnapshot,
		type KeptWindow,
		type ScrollAnchor
	} from '#lib/feed/store.ts';
	import { topJump } from '#lib/feed/top_jump.ts';
	import { alignShift, fillStep, rebase } from '#lib/feed/way_back.ts';
	import UserRow from '#lib/feed/UserRow.svelte';
	import { focusInside, landFocus, lost } from '#lib/focus.ts';
	import { keptMeta } from '#lib/meta.ts';

	// The home feed: chronological in this milestone (DESIGN 4.7.1), newest first, loaded page by
	// page as the end of the list comes near, with a real button for the keyboard. The store keeps
	// at most 100 posts in memory and therefore in the page (MAX_POSTS). Posts dropped above leave
	// a spacer of their height, so nothing on screen moves and the scroll position stays; "Load
	// posts above" at the foot of the spacer loads them back into it. Until the first page arrives
	// the feed holds a screen of height and shows a first failure in that space, so nothing below
	// it moves when the posts come. A page that arrives mounts a few cards per frame (batch.ts), so
	// no task is long on a phone. The foot below the list is rebuilt whenever more cards mount: a
	// new element is not a layout shift, and the empty reserve under it paints nothing, so a page
	// arriving while the reader waits at the end moves nothing on screen. Newer posts are asked
	// for by a pull down at the top on a touch screen and by Home tapped again; a pill that floats
	// over the page's top says "New posts" when a check in the background found some, and
	// "Refreshing" while a request runs. The empty feed shows a username search box and the five most followed public users
	// (PRD section 6).
	//
	// Above the feed, the mode switch (PRD R26): Ranked and Newest first while ranked is offered (an
	// adult, and GET /meta says the server serves it), else Newest first alone. A switch empties the
	// feed and starts it again in the chosen mode (home.ts) and saves the choice with PATCH /me
	// (mode_choice.svelte.ts); a save that fails says so and offers Try again. The story tray shows
	// the followed users with a live story, each opening the story viewer, after the viewer's own
	// tile. It is asked for as the page mounts and shown with the first page, so it never
	// moves the feed: when it has not answered 1 s after the first page, the feed shows without it
	// for this visit. The first page served ranked opens the ranked explanation once (RankedIntro,
	// loaded then).

	// The (app) layout renders this page only with a session.
	const feed = homeFeed(me.value?.user.id ?? '', () => rankedAllowed(me.value));
	// Until GET /meta has answered, ranked is not offered; a page served ranked was allowed.
	let rankedOn = $state(rankedOffered(me.value, keptMeta()) || homeServed() === 'ranked');
	// The mode served, or asked for before the first page answers, else the saved default.
	const shownMode = () =>
		allowedMode('home', rankedOn, homeMode() ?? storedMode('home', me.value, rankedOn));
	let mode: Mode = $state(shownMode());
	const choice = modeChoice('home', me.value, undefined, (m) => setMe(m));
	let introAsked = false;
	let switched = false;
	let modesRow: HTMLElement | undefined = $state();
	let Intro: Component<{ onclose: () => void }> | null = $state(null);
	const TRAY_WAIT_MS = 1000;
	let tray: StoryTrayEntry[] | null = $state.raw(keptTray.get(feed) ?? null);
	// The tray did not answer in time: the feed shows without it, and a late answer is not shown.
	let trayLate = $state(feed.snapshot.loaded && !keptTray.has(feed));

	// Replaced whole on every change of the store, never changed in place: no deep proxy.
	let snap: FeedSnapshot = $state.raw(feed.snapshot);
	let list: HTMLElement | undefined = $state();
	let foot: HTMLElement | undefined = $state();
	let firstBox: HTMLElement | undefined = $state();
	let said = $state('');
	let popular: UserBrief[] | null = $state(null);
	let spacer = $state(keptSpacer.get(feed) ?? 0);
	// The rendered entries are snap.entries[from, limit): from is above 0 only on the way back, while
	// the posts above the kept window come back.
	let from = $state(0);
	let limit = $state(0);
	let refreshing = $state(false);
	// Posts a background check prepended above the reader, still to be seen.
	let newAbove = $state(0);
	// The first failure's retry runs with its block still on screen, so focus stays on the button.
	let firstRetry = $state(false);
	let near = false;
	let footerSeen = false;
	// True while the store's own change runs: it keeps the footer in place itself.
	let inUpdate = false;
	let lastRefresh = 0;
	// The page's handling of the store's last change, done once it has rendered and kept the place.
	let changing: Promise<void> = Promise.resolve();
	// The entry that takes focus once mounted: the first of a page loaded from the foot's button.
	let focusEntry: string | null = null;
	// Focus left the foot's button when the last page arrived, before the sentence ending the list
	// could show: it lands there once the last step has mounted.
	let endOwed = false;
	let alive = true;

	const announce = createAnnouncer(Date.now);
	const jump = topJump(toTop);
	// The height of the "Load posts above" bar over the spacer: the button and the space below it.
	const EARLIER_BAR = 76;
	const REFRESH_GAP_MS = 60_000;
	// The way back renders 4 posts above the one on top and 5 below it first.
	const WINDOW_ABOVE = 4;
	const WINDOW = 10;

	const shown = $derived(snap.entries.slice(from, limit));
	// The story ring of a post's author, from the tray already loaded for the row above.
	const seenStories = readSeen();
	function storyRing(userId: string): 'new' | 'seen' | null {
		const entry = tray?.find((e) => e.user.id === userId);
		if (!entry) return null;
		return isSeen(seenStories, entry.user.id, entry.latest_story_at) ? 'seen' : 'new';
	}
	const ready = $derived(snap.loaded && (tray !== null || trayLate));

	const batcher = new MountBatcher(
		(n) => void onLimit(n),
		(fn) => requestAnimationFrame(fn),
		() => {},
		() => autoLoad()
	);
	// Mounted again with the feed kept (the way back): the window around the post that was on top
	// renders in the first render, before paint, below a spacer of the height above it, so that
	// post can be put back on top; the posts above and below it come back a step per frame
	// (fillAbove, the batcher). Without a kept window the whole kept list renders at once.
	// Each kept entry's distance below the first one when the reader left (KeptWindow.tops).
	let tops: ReadonlyMap<string, number> = new Map();
	const kept = feed.snapshot.loaded ? feed.takeWindow() : null;
	if (feed.snapshot.loaded) {
		const ids = feed.snapshot.entries.map((e) => e.post.id);
		const at = kept ? ids.indexOf(kept.id) : -1;
		if (kept && at >= 0) {
			from = at;
			spacer += kept.offset;
			tops = kept.tops ?? new Map();
			limit = batcher.seed(ids.slice(0, Math.min(ids.length, at + WINDOW)));
		} else limit = batcher.seed(ids);
	}

	// One more step of cards mounts above the foot. The footer stays put when it is the content in
	// view, and focus that was on the foot's control moves to the first card of the new page.
	async function onLimit(n: number): Promise<void> {
		if (n === limit) return;
		const had = focusInside(foot);
		const owed = endOwed && lost();
		// Measuring forces a layout in the middle of the step, so it happens only when the footer is
		// in view, as its observer says.
		const footer = !inUpdate && footerSeen && !captureAnchor(list) ? captureFooter() : null;
		limit = n;
		await tick();
		restoreFooter(footer);
		const entry = entryEl(focusEntry);
		landFocus(had || owed, entry, focusTarget());
		if (owed && focusTarget()) endOwed = false;
		// Used once: a later step must not send focus back to it.
		if (entry) focusEntry = null;
	}

	function entryEl(id: string | null): HTMLElement | null {
		return id && list ? list.querySelector<HTMLElement>(`[data-entry="${CSS.escape(id)}"]`) : null;
	}

	function focusTarget(): HTMLElement | null {
		return foot?.querySelector<HTMLElement>('[data-focus]') ?? null;
	}

	// Every change of the store keeps the post on screen in place: the spacer takes over the height
	// of posts dropped above and gives it back to posts loaded back, and whatever remains (a page
	// whose height changed, newer posts prepended) is corrected by scrolling.
	// The store answers the subscription at once with the snapshot the page started from.
	const unsubscribe = feed.subscribe((next) => {
		if (next !== snap) changing = onFeed(next);
	});

	// The explanation, once the feed in front of the user is served ranked.
	function offerIntro(): void {
		if (introAsked || !introDue(me.value, homeServed())) return;
		introAsked = true;
		import('#lib/components/RankedIntro.svelte').then(
			(m) => {
				if (alive && claimIntro(me.value, homeServed())) Intro = m.default;
			},
			() => (introAsked = false)
		);
	}

	async function onFeed(next: FeedSnapshot): Promise<void> {
		if (takeRefused()) choice.refused = true;
		if (takeFellBack()) choice.fallback();
		if (homeServed() === 'ranked') rankedOn = true;
		mode = shownMode();
		offerIntro();
		// A switch of mode, or the server, emptied the feed: nothing of the old list or its place is
		// kept.
		if (!next.loaded && snap.loaded) {
			snap = next;
			from = 0;
			spacer = 0;
			tops = new Map();
			newAbove = 0;
			focusEntry = null;
			endOwed = false;
			firstRetry = false;
			limit = batcher.seed([]);
			await tick();
			if (modesRow && modesRow.getBoundingClientRect().top < 0) modesRow.scrollIntoView();
			return;
		}
		if (switched && next.loaded) {
			switched = false;
			said = `Showing ${MODE_LABEL[mode]}.`;
		}
		// A jump to the top on the reader's request keeps no place.
		const anchor = jump.held ? null : captureAnchor(list);
		// Only a footer in view is measured: measuring forces a layout of the whole page.
		const footer = anchor || !footerSeen || jump.held ? null : captureFooter();
		const hadFirst = focusInside(firstBox);
		const hadFoot = focusInside(foot);
		const before = new Set(shown.map((e) => e.post.id));
		const dropped = leadingHeight(list, new Set(next.entries.map((e) => e.post.id)));
		const lastShown = shown.at(-1)?.post.id;
		const at =
			lastShown === undefined ? -1 : next.entries.findIndex((e) => e.post.id === lastShown);
		const appended = at >= 0 ? next.entries.slice(at + 1) : [];
		const added = next.entries.filter((e) => !before.has(e.post.id)).length;
		const first = before.size === 0;
		const wasEnded = snap.ended;
		focusEntry = hadFoot && appended.length > 0 ? appended[0].post.id : null;
		// While the posts above the window come back, the window starts at its first post kept.
		const moved = rebase(
			{ ids: snap.entries.map((e) => e.post.id), from, hasEarlier: snap.hasEarlier },
			next.entries.map((e) => e.post.id)
		);
		from = moved.from;
		snap = next;
		if (next.loaded) firstRetry = false;
		inUpdate = true;
		batcher.update(next.entries.map((e) => e.post.id));
		inUpdate = false;
		// New posts a background check put above the reader, out of view, are said by the top
		// control rather than by moving the page.
		if (!refreshing && !first && moved.fresh > 0) newAbove += moved.fresh;
		// The first page is the page itself; later loads are announced, sparingly.
		if (added > 0 && !first) said = announce.loaded(added) ?? said;
		if (snap.ended && !wasEnded && snap.entries.length > 0) {
			said = 'You have reached the end of your feed.';
		}
		await tick();
		const change = dropped - leadingHeight(list, before);
		if (change !== 0 && (spacer > 0 || change > 0)) {
			spacer = Math.max(0, spacer + change);
			await tick();
		}
		// At the top of the feed again, a height left over from rounding goes too. Less than a pixel
		// stays: a scroll cannot take it back, so removing it would move the post on screen.
		if (!snap.hasEarlier && spacer >= 1 && from === 0) {
			spacer = 0;
			await tick();
		}
		await keepPlace(anchor);
		restoreFooter(footer);
		landFocus(hadFirst, entryEl(snap.entries[0]?.post.id ?? null), focusTarget());
		landFocus(hadFoot, focusTarget());
		endOwed = hadFoot && snap.ended && !focusTarget();
		autoLoad();
	}

	// The way back rendered the window around the post on top first: the posts above it come back
	// a step per frame, each step taking its height out of the spacer, so nothing on screen moves.
	async function fillAbove(): Promise<void> {
		while (from > 0) {
			await new Promise((r) => requestAnimationFrame(r));
			if (!alive || from === 0) return;
			// One step a frame in all: the posts below the window come first.
			if (!batcher.done) continue;
			const was = shown[0]?.post.id;
			from = Math.max(0, from - MOUNT_STEP);
			// The spacer gives up the height the step takes: known from when the reader left, so the
			// page is not measured, or else (posts published while away) measured once rendered.
			const gone = was === undefined ? undefined : tops.get(was);
			const now = tops.get(snap.entries[from].post.id);
			let added: number;
			if (gone !== undefined && now !== undefined) added = gone - now;
			else {
				await tick();
				added = leadingHeight(list, new Set(was === undefined ? [] : [was]));
			}
			const step = fillStep(spacer, added);
			spacer = step.spacer;
			// Height the spacer did not stand for is scrolled past before paint, in whole pixels, so
			// nothing moves.
			if (step.scroll >= 1) {
				await tick();
				window.scrollBy(0, step.scroll);
			}
		}
		// At the top of the feed again, a height left over from rounding goes too, less than a pixel
		// excepted (see onFeed).
		if (alive && !snap.hasEarlier && spacer >= 1) {
			const anchor = captureAnchor(list);
			spacer = 0;
			await tick();
			await keepPlace(anchor);
		}
	}

	// Scrolls the post that was on screen back where it was after a change of the list. The browser
	// lands a scroll on whole pixels, so a fractional shift first takes the fraction into the spacer.
	async function keepPlace(anchor: ScrollAnchor | null): Promise<void> {
		const shift = anchorShift(list, anchor);
		if (shift === null) return;
		const { pad, scroll } = alignShift(shift);
		if (pad > 0) {
			spacer += pad;
			await tick();
		}
		if (scroll !== 0) window.scrollBy(0, scroll);
	}

	// Where the way back starts rendering: a few posts above the one on top, and how far below the
	// first post shown it was.
	function keepWindow(anchor: ScrollAnchor | null): KeptWindow | null {
		if (!anchor || !list) return null;
		const items = [...list.querySelectorAll<HTMLElement>('[data-entry]')];
		const at = items.findIndex((el) => el.dataset.entry === anchor.id);
		if (at < 0) return null;
		const top = items[0].getBoundingClientRect().top;
		const tops = new Map(
			items.map((el) => [el.dataset.entry ?? '', el.getBoundingClientRect().top - top])
		);
		const id = items[windowStart(at, WINDOW_ABOVE)].dataset.entry ?? '';
		return { id, offset: tops.get(id) ?? 0, tops };
	}

	function toTop(): void {
		newAbove = 0;
		window.scrollTo(0, 0);
	}

	async function showFresh(): Promise<void> {
		await jump.run(
			async () => {
				feed.showFresh();
				spacer = 0;
			},
			() => changing,
			() => true
		);
	}

	// Loads on while the end of the list is near and every card of the last page is mounted, but
	// never over a failure: the store's own back off or the user's retry decides when to ask again.
	function autoLoad(): void {
		if (ready && near && !footerSeen && batcher.done && snap.status === 'idle' && !snap.ended)
			void feed.loadMore();
	}

	async function loadPopular(): Promise<void> {
		try {
			const users = await api<UserBrief[]>('GET', '/suggestions/popular-users');
			popular = Array.isArray(users) ? users.slice(0, 5) : [];
		} catch {
			popular = [];
		}
	}

	$effect(() => {
		if (snap.loaded && snap.entries.length === 0 && snap.ended && popular === null) {
			void loadPopular();
		}
	});

	function refresh(): void {
		lastRefresh = Date.now();
		void feed.refresh();
	}

	// A pull down, the "New posts" pill and Home tapped again: newer posts kept apart replace the window, posts
	// already put above come into view, and otherwise the feed asks for the newest posts and shows
	// them from the top, in one press however many there are and wherever the window is.
	async function onRefresh(): Promise<void> {
		if (refreshing) return;
		if (snap.hasFresh) return showFresh();
		if (newAbove > 0) return toTop();
		refreshing = true;
		lastRefresh = Date.now();
		try {
			const got = await jump.run(
				async () => {
					const got = await feed.latest();
					if (got.replaced) spacer = 0;
					return got;
				},
				() => changing,
				(got) => got.added > 0 || got.replaced
			);
			const n = got.added;
			said = got.replaced
				? 'Showing the newest posts.'
				: n > 0
					? `${n} new ${n === 1 ? 'post' : 'posts'}.`
					: 'No new posts.';
		} finally {
			refreshing = false;
		}
	}

	function onVisibility(): void {
		if (document.visibilityState === 'visible' && Date.now() - lastRefresh > REFRESH_GAP_MS) {
			refresh();
		}
	}

	let observer: IntersectionObserver | undefined;
	let stopTap = () => {};
	let stopPull = () => {};
	let stopFooter = () => {};

	// A choice of mode is saved; another mode than the one shown starts the feed again in it.
	function choose(next: Mode): void {
		const m = allowedMode('home', rankedOn, next);
		if (!choice.pick(m, mode)) return;
		mode = m;
		switched = true;
		switchHomeMode(m);
		void feed.loadMore();
	}

	$effect(() => {
		if (!snap.loaded || tray !== null || trayLate) return;
		const id = setTimeout(() => (trayLate = true), TRAY_WAIT_MS);
		return () => clearTimeout(id);
	});

	// The tray settling after the first page shows the feed: the end of the list may be near.
	$effect(() => {
		if (ready) autoLoad();
	});

	// On a phone the feed order is a small menu opened from a chevron beside the brand in the bar:
	// the bar belongs to the shell, so the chevron is placed over it next to the brand's right edge.
	let menuOpen = $state(false);
	let chevron = $state<{ left: number; top: number; height: number } | null>(null);
	function placeChevron(): void {
		const brand = document.querySelector('.app .bar .brand');
		const phone = matchMedia('(max-width: 767.98px)').matches;
		if (!brand || !phone) {
			chevron = null;
			menuOpen = false;
			return;
		}
		const box = brand.getBoundingClientRect();
		chevron = { left: box.right, top: box.top, height: box.height };
	}
	const options = $derived(modeOptions('home', rankedOn));
	function pick(next: Mode): void {
		menuOpen = false;
		choose(next);
	}

	onMount(() => {
		placeChevron();
		addEventListener('resize', placeChevron);
		if (tray === null && !trayLate)
			void loadTray(feed).then((entries) => {
				if (!trayLate) tray = entries;
			});
		void rankedAllowed(me.value).then((on) => {
			if (!alive) return;
			rankedOn = on || homeServed() === 'ranked';
			mode = shownMode();
		});
		offerIntro();
		// The store keeps the place itself; the browser's own anchoring would correct twice.
		document.documentElement.style.overflowAnchor = 'none';
		document.addEventListener('visibilitychange', onVisibility);
		stopFooter = watchFooter((seen) => {
			footerSeen = seen;
			autoLoad();
		});
		stopTap = onHomeTap(() => {
			toTop();
			void onRefresh();
		});
		stopPull = watchPull(() => void onRefresh());
		if (snap.loaded) {
			// The rest of a kept window: the posts below it a step per frame, then those above.
			if (limit < snap.entries.length) batcher.update(snap.entries.map((e) => e.post.id));
			void fillAbove();
			refresh();
		} else void feed.loadMore();
		lastRefresh = Date.now();
	});

	$effect(() => {
		if (!foot) return;
		observer = new IntersectionObserver(
			(entries) => {
				near = entries.some((e) => e.isIntersecting);
				autoLoad();
			},
			// Two screens ahead, so a fast reader rarely reaches the end before the next page.
			{ rootMargin: '0px 0px 200% 0px' }
		);
		observer.observe(foot);
		return () => observer?.disconnect();
	});

	beforeNavigate(() => {
		keptSpacer.set(feed, spacer);
		const anchor = captureAnchor(list);
		feed.saveScroll(anchor);
		feed.saveWindow(keepWindow(anchor));
	});

	// Coming back (the browser's back or forward) puts the post that was on top back on top.
	afterNavigate(async (nav) => {
		const anchor = feed.takeScroll();
		if (nav.type !== 'popstate' || !anchor) return;
		await tick();
		restoreAnchor(list, anchor);
	});

	onDestroy(() => {
		alive = false;
		unsubscribe();
		batcher.dispose();
		stopTap();
		stopPull();
		stopFooter();
		feed.abort();
		if (typeof document !== 'undefined') {
			document.documentElement.style.overflowAnchor = '';
			document.removeEventListener('visibilitychange', onVisibility);
		}
	});

	function retryFirst(): void {
		firstRetry = true;
		void feed.retry();
	}

	const errorText = $derived(snap.failure ? feedMessage('feed', snap.failure) : '');
	const showError = $derived(snap.status === 'error' || snap.status === 'waiting');
	const busy = $derived(snap.status === 'loading');
	const fresh = $derived(snap.hasFresh || newAbove > 0);
</script>

<svelte:head>
	<title>Home · {__PRODUCT_NAME__}</title>
</svelte:head>

<h1 class="visually-hidden">Home</h1>

<p class="visually-hidden" aria-live="polite">{said}</p>

<svelte:window
	onkeydown={(e) => {
		if (e.key === 'Escape') menuOpen = false;
	}}
	onclick={(e) => {
		if (menuOpen && !(e.target as Element).closest('.mode-menu, .mode-chevron')) menuOpen = false;
	}}
/>

{#if chevron}
	<button
		class="mode-chevron"
		type="button"
		aria-haspopup="true"
		aria-expanded={menuOpen}
		style="inset-inline-start: {chevron.left}px; inset-block-start: {chevron.top}px; block-size: {chevron.height}px"
		onclick={() => (menuOpen = !menuOpen)}
	>
		<NavIcon name="chevron" size={16} />
		<span class="visually-hidden">Feed order</span>
	</button>
	{#if menuOpen}
		<div class="mode-menu" role="group" aria-label="Feed order">
			{#each options as option (option)}
				<button type="button" aria-pressed={option === mode} onclick={() => pick(option)}>
					{MODE_LABEL[option]}
				</button>
			{/each}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the terms page is a fixed path of the app, which has no base path -->
			<a href={TERMS_FEED_HREF}>How feeds work</a>
		</div>
	{/if}
{/if}

<div class="modes-row" bind:this={modesRow}>
	<ModeSwitch
		surface="home"
		{mode}
		ranked={rankedOn}
		onchoose={choose}
		notice={choice.notice}
		onretry={() => choice.save.retry()}
		ondismiss={() => choice.dismiss()}
	/>
</div>

<!-- The pill says that new posts wait above, or that the feed is being asked. It floats over the top
     of the page in a box without height, so its coming and going moves nothing. -->
<div class="top">
	{#if snap.loaded && snap.entries.length > 0 && (fresh || refreshing)}
		<button
			class="pill"
			type="button"
			aria-busy={refreshing ? 'true' : undefined}
			onclick={() => void onRefresh()}
		>
			{refreshing ? 'Refreshing…' : 'New posts'}
		</button>
	{/if}
</div>

<!-- The tray and the feed come as new boxes once the feed is ready: the box that held the screen
     while it loaded is not moved down by the tray, which would be a layout shift. -->
{#key ready}
	{#if ready}
		<StoriesStrip entries={tray ?? []} viewer={me.value?.user ?? null} />
	{/if}
	<div class="feed-wrap" class:pending={!ready}>
		{#if snap.hasEarlier}
			<!-- Over the spacer, the button sits at its foot, next to the first post shown. -->
			<div
				class="bar earlier"
				class:floating={spacer > 0}
				style:transform={spacer > 0 ? `translateY(${Math.max(0, spacer - EARLIER_BAR)}px)` : null}
			>
				<button
					class="pill"
					type="button"
					aria-disabled={busy ? 'true' : undefined}
					onclick={() => !busy && feed.loadEarlier()}
				>
					Load posts above
				</button>
			</div>
		{/if}

		{#if !ready}
			{#if showError || firstRetry}
				<div role="alert" class="failure first" bind:this={firstBox}>
					<p>{errorText}</p>
					<button
						type="button"
						aria-busy={busy ? 'true' : undefined}
						onclick={() => !busy && retryFirst()}
					>
						{busy ? 'Loading…' : 'Try again'}
					</button>
				</div>
			{:else}
				<p class="visually-hidden" role="status">Loading</p>
				<FeedSkeleton />
			{/if}
		{:else if snap.entries.length === 0 && snap.ended}
			<section class="empty" aria-labelledby="empty-title">
				<span class="art" aria-hidden="true"><NavIcon name="search" size={40} /></span>
				<h2 id="empty-title">Your feed is empty</h2>
				<p>Follow people to see their posts here.</p>
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
				<a class="primary" href={resolve('/(app)/search')}>Find people to follow</a>
				{#if popular && popular.length > 0}
					<h3>Most followed</h3>
					<ul class="users">
						{#each popular as user (user.id)}
							<UserRow {user} follow />
						{/each}
					</ul>
					<button class="secondary" type="button" onclick={refresh}>Show my feed</button>
				{/if}
			</section>
		{:else}
			<!-- The spacer is the list's own top padding: the list box neither moves nor shifts. -->
			<ol
				class="feed"
				style:padding-block-start={spacer > 0 ? `${spacer}px` : null}
				bind:this={list}
			>
				{#each shown as entry, i (entry.post.id)}
					<li data-entry={entry.post.id} tabindex="-1">
						<PostCard
							post={entry.post}
							requestId={entry.requestId}
							position={entry.position}
							priority={i === 0 && from === 0 && !snap.hasEarlier}
							story={storyRing(entry.post.author.id)}
						/>
					</li>
				{/each}
			</ol>
		{/if}
	</div>
{/key}

{#key limit}
	<div class="foot" class:reserve={ready && !snap.ended} bind:this={foot}>
		{#if !ready}
			<!-- The first page's state shows at the top of the feed. -->
		{:else if snap.ended && snap.entries.length > 0 && limit >= snap.entries.length}
			<p class="end" tabindex="-1" data-focus>You have reached the end of your feed.</p>
		{:else if !snap.ended}
			<!-- One button in every state, so focus stays on it from Try again to Loading. -->
			<div class="control">
				<button
					type="button"
					class="secondary"
					data-focus
					aria-busy={busy ? 'true' : undefined}
					onclick={() => !busy && (showError ? feed.retry() : feed.loadMore())}
				>
					{busy ? 'Loading…' : showError ? 'Try again' : 'Load more'}
				</button>
				{#if showError}<p role="alert">{errorText}</p>{/if}
			</div>
		{/if}
	</div>
{/key}

{#if Intro}
	<Intro onclose={() => (Intro = null)} />
{/if}

<style>
	.feed {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.feed > li:focus {
		outline: none;
	}
	.feed > li:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: -2px;
	}
	/* Until the first page arrives the feed fills the screen, so nothing below it moves. */
	.pending {
		min-block-size: 100vh;
		min-block-size: 100dvh;
	}
	.first {
		padding: var(--space-5) var(--gutter);
		text-align: center;
	}
	/* The mode switch takes the band under the header, and the control row the band above the
	   first post. */
	/* A phone shows no row of its own: the menu beside the brand holds the choice and the link to
	   how feeds work. The control is taken out of the page there, so neither the tab order nor the
	   accessibility tree holds a stop nobody can see. */
	@media (max-width: 767.98px) {
		.modes-row :global(.modes) {
			display: none;
		}
	}
	.mode-chevron {
		position: fixed;
		z-index: 8;
		display: grid;
		place-items: center;
		inline-size: var(--touch);
		padding: 0;
		border: 0;
		background: none;
		color: var(--text);
		cursor: pointer;
	}
	.mode-chevron :global(.icon) {
		transform: rotate(90deg);
	}
	.mode-menu {
		position: fixed;
		z-index: 9;
		inset-block-start: calc(env(safe-area-inset-top) + var(--topbar));
		inset-inline-start: 50%;
		transform: translateX(-50%);
		display: flex;
		flex-direction: column;
		min-inline-size: 200px;
		padding: var(--space-1) 0;
		border: 1px solid var(--hairline);
		border-radius: var(--radius);
		background: var(--bg);
		box-shadow: 0 8px 24px rgb(0 0 0 / 0.18);
	}
	.mode-menu button,
	.mode-menu a {
		display: flex;
		align-items: center;
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		background: none;
		color: var(--text);
		font: inherit;
		text-align: start;
		text-decoration: none;
		cursor: pointer;
	}
	.mode-menu button[aria-pressed='true'] {
		font-weight: 700;
	}
	.mode-menu a {
		color: var(--text-muted);
		border-block-start: 1px solid var(--hairline);
	}
	@media (min-width: 768px) {
		.mode-chevron,
		.mode-menu {
			display: none;
		}
	}
	@media (min-width: 768px) {
		.modes-row {
			margin-block-start: calc(-1 * var(--space-4));
		}
		/* The posts are 470 px wide, centred in the column; the stories and the mode row keep its width. */
		.feed,
		.foot > *,
		.empty {
			max-inline-size: var(--feed);
			margin-inline: auto;
		}
		.empty {
			inline-size: 100%;
		}
	}
	/* A box without height that sticks under the header; the pill hangs below its top edge. */
	.top {
		position: sticky;
		inset-block-start: calc(var(--header-stuck) + var(--space-2));
		z-index: 4;
		display: flex;
		justify-content: center;
		block-size: 0;
		pointer-events: none;
	}
	.top button {
		pointer-events: auto;
		min-block-size: var(--touch);
		background: var(--text);
		color: var(--bg);
		border-color: transparent;
		box-shadow: 0 2px 8px rgb(0 0 0 / 0.25);
	}
	.bar {
		display: flex;
		justify-content: center;
		padding: 0 var(--gutter) var(--space-4);
	}
	.feed-wrap {
		position: relative;
	}
	/* Placed by a transform, which moves it without a layout shift when the spacer changes. */
	.floating {
		position: absolute;
		inset-block-start: 0;
		inset-inline: 0;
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
	button[aria-busy='true'],
	button[aria-disabled='true'] {
		cursor: default;
		opacity: 0.7;
	}
	.pill {
		border-radius: 999px;
	}
	.foot {
		display: flex;
		justify-content: center;
		padding: var(--space-5) var(--gutter);
		text-align: center;
	}
	/* While more posts may come, a screen of room below the feed keeps the page footer out of view.
	   The room is empty: it paints nothing, so its moving is no layout shift. */
	.reserve {
		align-items: flex-start;
		min-block-size: 100vh;
		min-block-size: 100dvh;
	}
	.failure p,
	.end {
		margin: 0 0 var(--space-3);
		color: var(--text-muted);
	}
	/* The button keeps its place and size in every state, and a failure's sentence comes below
	   it, so neither a label change nor the sentence moves anything on screen. */
	.control {
		display: flex;
		flex-direction: column;
		align-items: center;
		inline-size: 100%;
	}
	.control button {
		min-inline-size: 9rem;
	}
	.control p {
		margin: var(--space-3) 0 0;
		color: var(--text-muted);
	}
	.end {
		margin: 0;
	}
	.empty {
		display: flex;
		flex-direction: column;
		align-items: center;
		padding: var(--space-6) var(--gutter) 0;
		text-align: center;
	}
	.art {
		display: grid;
		place-items: center;
		inline-size: 72px;
		block-size: 72px;
		margin-block-end: var(--space-3);
		border: 2px solid var(--text);
		border-radius: 50%;
	}
	.empty h2 {
		margin: 0 0 var(--space-1);
		font-size: var(--text-lg);
	}
	.empty h3 {
		align-self: flex-start;
		margin: var(--space-6) 0 var(--space-2);
		font-size: var(--text-base);
	}
	.empty p {
		margin: 0 0 var(--space-4);
		color: var(--text-muted);
	}
	.primary {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		padding: 0 var(--space-5);
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--on-accent);
		font-weight: 600;
		text-decoration: none;
	}
	.users {
		align-self: stretch;
		margin: 0 calc(-1 * var(--gutter)) var(--space-4);
		padding: 0;
		list-style: none;
	}
</style>
