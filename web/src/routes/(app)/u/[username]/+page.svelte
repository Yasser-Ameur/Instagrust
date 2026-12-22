<script lang="ts">
	import { onDestroy, onMount, tick, untrack, type Component } from 'svelte';
	import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { ApiFailure, api } from '#lib/api/client.ts';
	import type { PostView, Profile, StoryTrayEntry } from '#lib/api/types.ts';
	import { me, refreshMe } from '#lib/auth/session.svelte.ts';
	import Avatar from '#lib/components/Avatar.svelte';
	import FollowButton from '#lib/components/FollowButton.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import PostGrid from '#lib/components/PostGrid.svelte';
	import {
		captureAnchor,
		captureFooter,
		leadingHeight,
		restoreAnchor,
		restoreFooter,
		watchFooter
	} from '#lib/feed/anchor.ts';
	import { MountBatcher, windowStart } from '#lib/feed/batch.ts';
	import PageBar from '#lib/components/PageBar.svelte';
	import { liveDevices, offerMessage } from '#lib/chat/message_access.ts';
	import { directChatWith } from '#lib/feed/direct_chat.ts';
	import { keptMeta, loadMeta } from '#lib/meta.ts';
	import { isSeen, readSeen } from '#lib/feed/seen_stories.ts';
	import { canSeePosts, offersFollow, type FollowState } from '#lib/feed/follow.ts';
	import { isId, isUsername, listHref } from '#lib/feed/links.ts';
	import { SHARE_WORDS, shareLink } from '#lib/feed/share_link.ts';
	import { feedMessage } from '#lib/feed/messages.ts';
	import NotFound from '#lib/feed/NotFound.svelte';
	import { forgetKeptGrid, keepGrid, keptGrid, listenAgain } from '#lib/feed/kept_grid.ts';
	import { gridFor, type GridStore } from '#lib/feed/profile_grid.ts';
	import { OwnTiles } from '#lib/feed/own_tiles.svelte.ts';
	import {
		browserWatch,
		checkOwnTiles,
		deleteUnpublished,
		noPostsYet,
		pollUnpublished
	} from '#lib/feed/unpublished.ts';
	import type { FeedSnapshot, KeptWindow, ScrollAnchor } from '#lib/feed/store.ts';
	import { focusInside, landFocus } from '#lib/focus.ts';
	import { postPath, profilePath, takeStart } from '#lib/start_data.ts';

	// A user's profile (DESIGN 4.4.3: GET /users/by-username/{username}): the header, the follow
	// button, and the grid of posts (GET /users/{user_id}/posts?kind=grid) when the viewer may see
	// them. An unknown user and a user hidden from the viewer both answer 404 and get the same
	// neutral page. Grid pages hold 24 posts, a multiple of the three columns, and the grid keeps at
	// most 240 in memory. As in the home feed, rows dropped above leave a spacer of their height in
	// the grid's top padding and the tile on screen is kept in place by the page itself, so the
	// browser's scroll anchoring, which Safari lacks, plays no part. An arriving page mounts two
	// rows per frame, and the foot below the grid is rebuilt with each step, as on the home feed,
	// so nothing on screen shifts while the reader waits at the end. The own profile carries the
	// links to edit the profile and to sign out; another user's profile has a back control.

	// The height of the "Load posts above" bar over the spacer: the button and the space below it.
	const EARLIER_BAR = 76;

	type View =
		| { state: 'loading' }
		| { state: 'not_found' }
		| { state: 'error'; failure: unknown }
		| { state: 'ready'; profile: Profile };

	// The profile just left, kept with its grid: the way back shows both in the first render.
	let back = keptGrid(
		untrack(() => page.params.username ?? ''),
		untrack(() => me.value?.user.id)
	);
	let view = $state<View>(back ? { state: 'ready', profile: back.profile } : { state: 'loading' });
	let grid: GridStore | null = back?.store ?? null;
	// A kept grid hears its first pages for this page now; the page that kept it is gone. Done as
	// the page starts: loading the kept profile clears `back` before the page mounts.
	if (back) listenAgain(back, receiveTiles);
	let gridSnap: FeedSnapshot | null = $state.raw(back?.store.snapshot ?? null);
	let stopGrid = () => {};
	// The follow button's state since the profile loaded; on a private account only what the
	// server confirmed.
	let shownFollow: FollowState | null = $state(null);
	// The author's own processing and failed posts, from the first grid page (DESIGN 6.5).
	let tiles = $state.raw(back?.tiles ?? new OwnTiles());
	let deleteAlert = $state('');
	let gridBox: HTMLElement | undefined = $state();
	let spacer = $state(back?.spacer ?? 0);
	// The rendered tiles are the grid's entries [from, limit): from is above 0 only on the way back,
	// while the rows above the kept window come back.
	let from = $state(0);
	let limit = $state(0);
	let alive = true;
	let foot: HTMLElement | undefined = $state();
	let stateBox: HTMLElement | undefined = $state();
	let heading: HTMLElement | undefined = $state();
	let focusEntry: string | null = null;
	let near = false;
	let footerSeen = false;
	// True while the store's own change runs: it keeps the footer in place itself.
	let inUpdate = false;
	let controller: AbortController | null = null;

	const username = $derived(page.params.username ?? '');

	const GRID_STEP = 12;
	// The way back renders the 3 rows above the tile on top and 9 rows from it first.
	const WINDOW_ABOVE = 9;
	const WINDOW = 36;
	// Rows come back above in steps of two: each step measures the page twice to keep the place.
	const FILL_STEP = 6;
	const batcher = new MountBatcher(
		(n) => void onLimit(n),
		(fn) => requestAnimationFrame(fn),
		() => {},
		() => autoLoad(),
		// Tiles are light: twelve a frame, four rows of the grid.
		GRID_STEP
	);
	// On the way back the rows around the tile that was on top render first, below a spacer of the
	// height above them; the rest comes back a step per frame (fillAbove, the batcher). Without a
	// kept window the whole kept grid renders at once.
	// Each kept entry's distance below the first one when the reader left (KeptWindow.tops).
	let tops: ReadonlyMap<string, number> = new Map();
	if (back) {
		const ids = back.store.snapshot.entries.map((e) => e.post.id);
		const kept = back.store.takeWindow();
		const at = kept ? ids.indexOf(kept.id) : -1;
		if (kept && at >= 0) {
			from = at;
			spacer += kept.offset;
			tops = kept.tops ?? new Map();
			limit = batcher.seed(ids.slice(0, Math.min(ids.length, at + WINDOW)));
		} else limit = batcher.seed(ids);
		// The store answers the subscription at once with the snapshot the page started from.
		stopGrid = back.store.subscribe((s) => {
			if (s !== gridSnap) void onGrid(s);
		});
	}

	async function fillAbove(): Promise<void> {
		while (from > 0) {
			await new Promise((r) => requestAnimationFrame(r));
			if (!alive || from === 0) return;
			// One step a frame in all: the posts below the window come first.
			if (!batcher.done) continue;
			const was = shown[0]?.id;
			from = Math.max(0, from - FILL_STEP);
			// The spacer gives up exactly the height the step takes, known from when the reader left,
			// so the page is not measured and nothing on screen moves.
			const gone = was === undefined ? undefined : tops.get(was);
			// At the top the first cell is the first lead cell, when the author has any.
			const first = (from === 0 ? lead[0]?.post : undefined) ?? shown[0];
			const now = first === undefined ? undefined : tops.get(first.id);
			if (gone !== undefined && now !== undefined) spacer = Math.max(0, spacer - (gone - now));
			else {
				const before = new Set(was === undefined ? [] : [was]);
				await tick();
				spacer = Math.max(0, spacer - leadingHeight(gridBox, before));
			}
		}
		if (alive && gridSnap && !gridSnap.hasEarlier && spacer > 0) {
			const anchor = captureAnchor(gridBox);
			spacer = 0;
			await tick();
			restoreAnchor(gridBox, anchor);
		}
	}

	// Where the way back starts rendering: the row 3 rows above the tile on top, and how far below
	// the first tile shown it was.
	function keepWindow(anchor: ScrollAnchor | null): KeptWindow | null {
		if (!anchor || !gridBox) return null;
		const items = [...gridBox.querySelectorAll<HTMLElement>('[data-entry]')];
		const at = items.findIndex((el) => el.dataset.entry === anchor.id);
		if (at < 0) return null;
		const top = items[0].getBoundingClientRect().top;
		const tops = new Map(
			items.map((el) => [el.dataset.entry ?? '', el.getBoundingClientRect().top - top])
		);
		const id = items[windowStart(at, WINDOW_ABOVE, 3)].dataset.entry ?? '';
		return { id, offset: tops.get(id) ?? 0, tops };
	}

	function tileLink(id: string | null): HTMLElement | null {
		if (!id || !gridBox) return null;
		return gridBox.querySelector<HTMLElement>(`[data-entry="${CSS.escape(id)}"] a`);
	}

	function focusTarget(): HTMLElement | null {
		return foot?.querySelector<HTMLElement>('[data-focus]') ?? null;
	}

	async function onLimit(n: number): Promise<void> {
		if (n === limit) return;
		const had = focusInside(foot);
		// Measuring forces a layout in the middle of the step, so it happens only when the footer is
		// in view, as its observer says.
		const footer = !inUpdate && footerSeen && !captureAnchor(gridBox) ? captureFooter() : null;
		limit = n;
		await tick();
		restoreFooter(footer);
		const entry = tileLink(focusEntry);
		landFocus(had, entry, focusTarget());
		// Used once: a later step must not send focus back to it.
		if (entry) focusEntry = null;
	}

	// Every change of the grid keeps the tile on screen in place: the spacer takes over the height
	// of rows dropped above and gives it back to rows loaded back.
	async function onGrid(next: FeedSnapshot): Promise<void> {
		const anchor = captureAnchor(gridBox);
		// Only a footer in view is measured: measuring forces a layout of the whole page.
		const footer = anchor || !footerSeen ? null : captureFooter();
		const hadFoot = focusInside(foot);
		const before = new Set(shown.map((p) => p.id));
		const dropped = leadingHeight(gridBox, new Set(next.entries.map((e) => e.post.id)));
		const lastShown = shown.at(-1)?.id;
		const at =
			lastShown === undefined ? -1 : next.entries.findIndex((e) => e.post.id === lastShown);
		focusEntry =
			hadFoot && at >= 0 && at + 1 < next.entries.length ? next.entries[at + 1].post.id : null;
		// While the rows above the window come back, the window starts at its first tile kept.
		if (from > 0)
			from = Math.max(
				0,
				next.entries.findIndex((e) => before.has(e.post.id))
			);
		gridSnap = next;
		inUpdate = true;
		batcher.update(next.entries.map((e) => e.post.id));
		inUpdate = false;
		await tick();
		const change = dropped - leadingHeight(gridBox, before);
		if (change !== 0 && (spacer > 0 || change > 0)) {
			spacer = Math.max(0, spacer + change);
			await tick();
		}
		if (!next.hasEarlier && spacer > 0 && from === 0) {
			spacer = 0;
			await tick();
		}
		restoreAnchor(gridBox, anchor);
		restoreFooter(footer);
		landFocus(hadFoot, focusTarget());
		autoLoad();
	}

	function autoLoad(): void {
		if (
			near &&
			!footerSeen &&
			grid &&
			batcher.done &&
			gridSnap?.status === 'idle' &&
			!gridSnap.ended
		) {
			void grid.loadMore();
		}
	}

	async function load(name: string): Promise<void> {
		// The kept profile is on screen already: it is only brought up to date.
		if (back?.name === name) {
			back = null;
			return refreshProfile(name);
		}
		back = null;
		controller?.abort();
		stopGrid();
		grid?.abort();
		if (grid) grid.onUnpublished = null;
		grid = null;
		gridSnap = null;
		spacer = 0;
		from = 0;
		limit = 0;
		batcher.update([]);
		shownFollow = null;
		tiles = new OwnTiles();
		deleteAlert = '';
		if (!isUsername(name)) {
			view = { state: 'not_found' };
			return;
		}
		const retried = focusInside(stateBox);
		view = { state: 'loading' };
		const c = new AbortController();
		controller = c;
		try {
			// The profile may already be on its way, asked for as the app started.
			const profile =
				(await takeStart<Profile>(profilePath(name))) ??
				(await api<Profile>('GET', profilePath(name), undefined, { signal: c.signal }));
			if (c.signal.aborted) return;
			view = { state: 'ready', profile };
			await tick();
			landFocus(retried, heading);
			if (profile.can_view_posts && isId(profile.user.id)) {
				// Only the own profile listens for the processing and failed posts.
				const own = profile.relationship === null || profile.user.id === me.value?.user.id;
				const store = gridFor(profile.user.id);
				if (own) store.onUnpublished = receiveTiles;
				grid = store;
				stopGrid = store.subscribe((s) => void onGrid(s));
				void store.loadMore();
			}
		} catch (e) {
			if (c.signal.aborted) return;
			view =
				e instanceof ApiFailure && e.status === 404
					? { state: 'not_found' }
					: { state: 'error', failure: e };
			await tick();
			landFocus(retried, stateBox?.querySelector('button'));
		}
	}

	// A first page's unpublished posts. A tile that left the list without its post on that page
	// published beyond it, or went: its post is asked for at once, and held in the tile's cell when
	// published, the profile then read again for its counts. A failure leaves the tile waiting; the
	// watch asks for it again.
	function receiveTiles(list: PostView[], sent: number, items: PostView[]): void {
		tiles.receive(list, sent, items);
		tiles.askWaiting(getPost, readCounts).catch(() => {});
	}
	const getPost = (id: string, signal: AbortSignal) =>
		api<PostView>('GET', postPath(id), undefined, { signal });
	const readCounts = () => void refreshProfile(username);

	// A failed post goes after the browser's own confirmation; a 204 or a 404 takes its tile away,
	// the counts are read again, and focus moves to the next failed tile's Delete, else the heading.
	async function removeUnpublished(p: PostView): Promise<void> {
		if (!confirm('Delete this post? This cannot be undone.')) return;
		deleteAlert = '';
		const at = tiles.posts.findIndex((x) => x.id === p.id);
		try {
			if (!(await tiles.remove(p.id, deleteUnpublished))) return;
			const left = tiles.posts;
			const next =
				left.slice(Math.max(0, at)).find((x) => x.state === 'failed') ??
				left.findLast((x) => x.state === 'failed');
			await tick();
			const target = next
				? document.querySelector<HTMLElement>(`[data-delete="${CSS.escape(next.id)}"]`)
				: heading;
			target?.focus();
			void refreshProfile(username);
		} catch (e) {
			deleteAlert = feedMessage('profile', e);
		}
	}

	// The follow button's new state. On a private account it changes only once the server
	// confirmed: after an unfollow the posts are no longer the viewer's to see, so the page shows
	// the followers only note without a button at once, and reads the profile again for its counts.
	function followChanged(s: FollowState): void {
		shownFollow = s;
		if (s === 'none' && profile?.user.is_private) void refreshProfile(username);
	}

	// Counts and the follow state may have changed while the reader was away; a failure keeps the
	// kept profile on screen.
	async function refreshProfile(name: string): Promise<void> {
		const c = new AbortController();
		controller = c;
		try {
			const profile = await api<Profile>(
				'GET',
				`/users/by-username/${encodeURIComponent(name)}`,
				undefined,
				{ signal: c.signal }
			);
			if (!c.signal.aborted && view.state === 'ready' && profile.user.id === view.profile.user.id)
				view = { state: 'ready', profile };
		} catch {
			// The kept profile stays.
		}
	}

	$effect(() => {
		const name = username;
		untrack(() => void load(name));
	});

	$effect(() => {
		const sentinel = foot;
		if (!sentinel) return;
		const observer = new IntersectionObserver(
			(entries) => {
				near = entries.some((e) => e.isIntersecting);
				autoLoad();
			},
			// Two screens ahead, so a fast reader rarely reaches the end before the next page.
			{ rootMargin: '0px 0px 200% 0px' }
		);
		observer.observe(sentinel);
		return () => observer.disconnect();
	});

	onMount(() => {
		// The page keeps the place itself; the browser's own anchoring would correct twice.
		document.documentElement.style.overflowAnchor = 'none';
		const stopFooter = watchFooter((seen) => {
			footerSeen = seen;
			autoLoad();
		});
		// The rest of a kept window: the rows below it a step per frame, then those above.
		if (gridSnap && limit < gridSnap.entries.length)
			batcher.update(gridSnap.entries.map((e) => e.post.id));
		void fillAbove();
		return () => {
			stopFooter();
			document.documentElement.style.overflowAnchor = '';
		};
	});

	beforeNavigate(() => {
		if (!grid || !profile) return;
		if (!me.value) return;
		keepGrid({
			name: username,
			viewer: me.value.user.id,
			profile,
			store: grid,
			spacer,
			tiles
		});
		const anchor = captureAnchor(gridBox);
		grid.saveScroll(anchor);
		grid.saveWindow(keepWindow(anchor));
	});

	// Coming back (the browser's back or forward) puts the tile that was on top back on top.
	afterNavigate(async (nav) => {
		const anchor = grid?.takeScroll() ?? null;
		if (nav.type !== 'popstate' || !anchor) return;
		await tick();
		restoreAnchor(gridBox, anchor);
	});

	// While a processing tile shows or a tile waits for its post, the first page is read again with
	// backoff and the waiting posts asked for, so the tile turns into a post and the count follows
	// without a reload (DESIGN 6.5).
	// A 401: GET /me says whether the session ended; if so the signed in layout sends the reader to
	// sign in.
	const browser = browserWatch(async () => (await refreshMe()) === null);
	const watch = () =>
		pollUnpublished({
			...browser,
			pending: () => tiles.pending(),
			check: async () =>
				grid ? checkOwnTiles(grid, tiles, getPost, readCounts, browser.later) : false
		});

	let poll: ReturnType<typeof pollUnpublished> | null = null;
	onMount(() => {
		poll = watch();
		poll.kick();
		return () => poll?.stop();
	});

	$effect(() => {
		if (tiles.posts.length > 0) untrack(() => poll?.kick());
	});

	onDestroy(() => {
		// Kept or not, the grid no longer speaks to this page.
		if (grid) grid.onUnpublished = null;
		alive = false;
		batcher.dispose();
		controller?.abort();
		stopGrid();
		grid?.abort();
	});

	const profile = $derived(view.state === 'ready' ? view.profile : null);
	// Message needs chat served by this server and a device of the viewer's own; both are read
	// after the page starts, and the button waits for them.
	let served: boolean | null = $state(keptMeta()?.chat_enabled ?? null);
	let devices: number | null = $state(null);
	const chatOn = $derived(offerMessage(served, devices));
	// The conversation the viewer already has with this person, when the server lists one: Message
	// then opens it, and otherwise leads to the compose page as before.
	let chatId: string | null = $state(null);
	$effect(() => {
		const id = profile?.user.id;
		chatId = null;
		if (!chatOn || !id || isSelf) return;
		const stop = new AbortController();
		void directChatWith(id, stop.signal).then((found) => {
			if (!stop.signal.aborted) chatId = found;
		});
		return () => stop.abort();
	});
	const isSelf = $derived(
		profile !== null && (profile.relationship === null || profile.user.id === me.value?.user.id)
	);
	// The first cells: the author's processing and failed posts, and the posts that published from
	// them, which the rest of the grid leaves out. They show while the grid's top is rendered.
	const lead = $derived(isSelf && from === 0 && !gridSnap?.hasEarlier ? tiles.lead() : []);
	const shown = $derived.by(() => {
		const held = new Set(lead.map((c) => c.post.id));
		return (gridSnap?.entries ?? [])
			.slice(from, limit)
			.map((e) => e.post)
			.filter((p) => !held.has(p.id));
	});
	// The report dialog's code and the menu's load on the first tap, so the profile does not carry
	// them.
	type ReportDialogType = Component<{
		target: { type: 'user'; id: string };
		noun: string;
		onclose: () => void;
	}>;
	type ProfileMenuType = Component<{
		userId: string;
		username: string;
		name: string;
		muting: boolean;
		onreport: () => void;
		onblocked: () => void;
		onclose: () => void;
	}>;
	let ReportDialog: ReportDialogType | null = $state(null);
	let ProfileMenu: ProfileMenuType | null = $state(null);
	let reporting = $state(false);
	let menuOpen = $state(false);
	let reportFailed = $state(false);
	async function toggleMenu(): Promise<void> {
		reportFailed = false;
		if (menuOpen) return closeMenu();
		try {
			ProfileMenu ??= (await import('#lib/components/ProfileMenu.svelte'))
				.default as ProfileMenuType;
			menuOpen = true;
		} catch {
			reportFailed = true;
		}
	}
	function closeMenu(): void {
		menuOpen = false;
		document.querySelector<HTMLElement>('button.more')?.focus({ preventScroll: true });
	}
	async function openReport(): Promise<void> {
		reportFailed = false;
		try {
			ReportDialog ??= (await import('#lib/components/ReportDialog.svelte'))
				.default as ReportDialogType;
			reporting = true;
		} catch {
			reportFailed = true;
		}
	}
	// A block hides the profile, so the screen goes to the list where it can be undone.
	function blocked(): void {
		forgetKeptGrid();
		void goto(resolve('/(app)/settings/blocks'));
	}
	function closeReport(): void {
		reporting = false;
		document.querySelector<HTMLElement>('button.more')?.focus({ preventScroll: true });
	}
	const initialFollow = $derived(profile?.relationship?.following ?? 'none');
	// The follower count follows the button: one more or one less than the server's figure.
	const followers = $derived.by(() => {
		if (!profile) return 0;
		const was = initialFollow === 'following' ? 1 : 0;
		const now = (shownFollow ?? initialFollow) === 'following' ? 1 : 0;
		return Math.max(0, profile.follower_count - was + now);
	});

	const number = new Intl.NumberFormat();
	const count = (n: number) => number.format(Number.isFinite(n) ? n : 0);
	const plural = (n: number, one: string, many: string) => (n === 1 ? one : many);

	// The picture: 77 px on a phone, 150 px from 768 px. The ring shows when the account has a story,
	// read from the story tray (the viewer's own stories and those of the people they follow).
	let avatarSize = $state(76);
	let phone = $state(true);
	let said = $state('');
	let saidTimer: ReturnType<typeof setTimeout> | undefined;
	onDestroy(() => clearTimeout(saidTimer));
	// Share profile: the device's share sheet where there is one, else the link copied, and a
	// visible line says when it was copied.
	async function shareProfile(): Promise<void> {
		if (!profile) return;
		const url = new URL(profilePath(profile.user.username), location.href).href;
		said = SHARE_WORDS[await shareLink(url, navigator)];
		clearTimeout(saidTimer);
		if (said) saidTimer = setTimeout(() => (said = ''), 3000);
	}
	let tray: StoryTrayEntry[] = $state.raw([]);
	const seen = readSeen();
	const storyEntry = $derived(
		profile ? (tray.find((e) => e.user.id === profile.user.id) ?? null) : null
	);
	onMount(() => {
		const wide = matchMedia('(min-width: 768px)');
		const size = () => {
			avatarSize = wide.matches ? 150 : 76;
			phone = !wide.matches;
		};
		size();
		wide.addEventListener('change', size);
		void loadMeta().then((m) => {
			if (alive && m) served = m.chat_enabled;
		});
		void liveDevices().then((n) => {
			if (alive) devices = n;
		});
		void api<StoryTrayEntry[]>('GET', '/stories/tray').then(
			(list) => {
				if (alive && Array.isArray(list)) tray = list;
			},
			() => {}
		);
		return () => wide.removeEventListener('change', size);
	});

	// The grids: posts, and reels when the loaded posts hold any.
	let tab = $state<'posts' | 'reels'>('posts');
	const reelCount = $derived(shown.filter((p) => p.kind === 'reel').length);
	$effect(() => {
		if (tab === 'reels' && reelCount === 0) tab = 'posts';
	});
	function tabKey(event: KeyboardEvent): void {
		if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return;
		event.preventDefault();
		tab = tab === 'posts' ? 'reels' : 'posts';
		void tick().then(() => document.getElementById(`tab-${tab}`)?.focus());
	}

	// The settings list of the own profile: opens under the gear, closes on Escape and outside.
	let ownOpen = $state(false);
	function ownKey(event: KeyboardEvent): void {
		if (ownOpen && event.key === 'Escape') {
			ownOpen = false;
			document.querySelector<HTMLElement>('button.gear')?.focus();
		}
	}
	function ownOutside(event: PointerEvent): void {
		if (ownOpen && !(event.target as Element | null)?.closest('.own-menu')) ownOpen = false;
	}
</script>

<svelte:head>
	<title>{profile ? profile.user.username : 'Profile'} · {__PRODUCT_NAME__}</title>
</svelte:head>

<svelte:window onkeydown={ownKey} onpointerdown={ownOutside} />

{#snippet ownMenu()}
	<span class="own-menu">
		<button
			class="icon-btn gear"
			type="button"
			aria-expanded={ownOpen}
			aria-controls="own-list"
			aria-label="Settings"
			onclick={() => (ownOpen = !ownOpen)}
		>
			<NavIcon name="settings" />
		</button>
		<ul id="own-list" class="own" hidden={!ownOpen}>
			<!-- eslint-disable svelte/no-navigation-without-resolve -- fixed paths of the app, which has no base path -->
			<li>
				<a href="/settings/profile">Edit profile</a>
			</li>
			<li><a href="/settings/privacy">Privacy</a></li>
			<li><a href="/settings/security">Security</a></li>
			<li><a href="/settings/devices">Devices</a></li>
			<!-- eslint-enable svelte/no-navigation-without-resolve -->
			<li><a href={resolve('/(auth)/logout')}>Sign out</a></li>
		</ul>
	</span>
{/snippet}

{#snippet moreButton()}
	{#if profile}
		<button
			class="icon-btn more"
			type="button"
			aria-expanded={menuOpen}
			aria-label="More actions for {profile.user.username}"
			onclick={toggleMenu}
		>
			<NavIcon name="dots" />
		</button>
	{/if}
{/snippet}

{#if view.state === 'not_found'}
	<NotFound />
{:else if view.state === 'error'}
	<section class="state" role="alert" bind:this={stateBox}>
		<h1>Profile</h1>
		<p>{feedMessage('profile', view.failure)}</p>
		<button type="button" onclick={() => load(username)}>Try again</button>
	</section>
{:else if view.state === 'loading'}
	<p class="visually-hidden" role="status">Loading</p>
	<div class="head skeleton-head" aria-hidden="true">
		<span class="pic skeleton"></span>
		<span class="line skeleton"></span>
	</div>
{:else if profile}
	{@const followersLink = listHref(profile.user.username, 'followers')}
	{@const followingLink = listHref(profile.user.username, 'following')}
	{@const shownName = profile.user.display_name.trim()}
	{#if isSelf}
		<PageBar phoneOnly align="start" title={profile.user.username}>
			{#snippet end()}
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
				<a class="bar-button" href="/new">
					<NavIcon name="new" />
					<span class="visually-hidden">New post</span>
				</a>
				{@render ownMenu()}
			{/snippet}
		</PageBar>
	{:else}
		<PageBar phoneOnly back="" title={profile.user.username}>
			{#snippet end()}
				{@render moreButton()}
			{/snippet}
		</PageBar>
	{/if}
	<div class="profile wide-page">
		<section class="head" aria-labelledby="profile-name">
			<div class="pic">
				{#if storyEntry}
					{@const ring = isSeen(seen, storyEntry.user.id, storyEntry.latest_story_at)
						? 'seen'
						: 'new'}
					<!-- eslint-disable svelte/no-navigation-without-resolve -- built from a user id the server sent, and the app has no base path -->
					<a
						class="ring {ring}"
						href="/stories/{encodeURIComponent(storyEntry.user.id)}"
						aria-label="View the story of {profile.user.username}, {ring}"
					>
						<span class="gap"><Avatar user={profile.user} size={avatarSize} /></span>
					</a>
					<!-- eslint-enable svelte/no-navigation-without-resolve -->
				{:else}
					<span class="ring none">
						<span class="gap"><Avatar user={profile.user} size={avatarSize} /></span>
					</span>
				{/if}
			</div>

			<div class="uname">
				<h1 id="profile-name" tabindex="-1" bind:this={heading}>
					<bdi>{profile.user.username}</bdi>
					{#if profile.user.is_private}
						<span class="lock" title="Private account"><NavIcon name="lock" size={16} /></span>
						<span class="visually-hidden">Private account</span>
					{/if}
				</h1>
				<div class="actions">
					{#if !isSelf && offersFollow(profile.relationship)}
						{#key profile.user.id}
							<FollowButton
								userId={profile.user.id}
								username={profile.user.username}
								initial={initialFollow}
								optimistic={!profile.user.is_private}
								onchange={followChanged}
							/>
						{/key}
						{#if chatOn}
							<!-- eslint-disable svelte/no-navigation-without-resolve -- the compose path is a fixed path of the app with a checked username, which has no base path -->
							<a
								class="btn"
								href={chatId
									? resolve('/(app)/chat/[id]', { id: chatId })
									: `/chat/new?to=${encodeURIComponent(profile.user.username)}`}
							>
								Message
							</a>
							<!-- eslint-enable svelte/no-navigation-without-resolve -->
						{/if}
					{:else if isSelf}
						<a class="btn" href={resolve('/(app)/settings/profile')}>Edit profile</a>
						<button class="btn" type="button" onclick={shareProfile}>Share profile</button>
					{/if}
					{#if !phone}
						{#if isSelf}
							{@render ownMenu()}
						{:else}
							{@render moreButton()}
						{/if}
					{/if}
				</div>
				<span class="said" role="status">{said}</span>
			</div>

			<ul class="counts">
				<li>
					<strong>{count(profile.post_count)}</strong>
					<span>{plural(profile.post_count, 'post', 'posts')}</span>
				</li>
				<li>
					{#if followersLink}
						<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- listHref builds the path from a checked username -->
						<a href={followersLink}>
							<strong>{count(followers)}</strong>
							<span>{plural(followers, 'follower', 'followers')}</span>
						</a>
					{:else}
						<strong>{count(followers)}</strong>
						<span>{plural(followers, 'follower', 'followers')}</span>
					{/if}
				</li>
				<li>
					{#if followingLink}
						<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- listHref builds the path from a checked username -->
						<a href={followingLink}>
							<strong>{count(profile.following_count)}</strong>
							<span>following</span>
						</a>
					{:else}
						<strong>{count(profile.following_count)}</strong>
						<span>following</span>
					{/if}
				</li>
			</ul>

			<div class="about">
				{#if shownName}<p class="display" dir="auto"><bdi>{shownName}</bdi></p>{/if}
				{#if profile.bio}
					<p class="bio" dir="auto">{profile.bio}</p>
				{/if}
			</div>
		</section>

		{#if !isSelf && menuOpen && ProfileMenu}
			<div class="menu-box">
				<ProfileMenu
					userId={profile.user.id}
					username={profile.user.username}
					name={profile.user.display_name.trim() || profile.user.username}
					muting={profile.relationship?.muting ?? false}
					onreport={openReport}
					onblocked={blocked}
					onclose={closeMenu}
				/>
			</div>
		{/if}
		{#if reportFailed}
			<p class="report-failed" role="alert">The report form could not be loaded. Try again.</p>
		{/if}
		{#if reporting && ReportDialog}
			<ReportDialog
				target={{ type: 'user', id: profile.user.id }}
				noun="profile"
				onclose={closeReport}
			/>
		{/if}

		<section class="posts" aria-labelledby="posts-title">
			<h2 id="posts-title" class="visually-hidden">Posts</h2>
			{#if canSeePosts(profile, shownFollow)}
				<div class="tabs" role="tablist" aria-label="Grids">
					<button
						type="button"
						role="tab"
						id="tab-posts"
						aria-selected={tab === 'posts'}
						aria-label="Posts"
						tabindex={tab === 'posts' ? 0 : -1}
						onclick={() => (tab = 'posts')}
						onkeydown={tabKey}
					>
						<NavIcon name="grid" size={phone ? 24 : 12} filled={tab === 'posts'} />
						<span class="tab-label" aria-hidden="true">Posts</span>
					</button>
					{#if reelCount > 0}
						<button
							type="button"
							role="tab"
							id="tab-reels"
							aria-selected={tab === 'reels'}
							aria-label="Reels"
							tabindex={tab === 'reels' ? 0 : -1}
							onclick={() => (tab = 'reels')}
							onkeydown={tabKey}
						>
							<NavIcon name="reels" size={phone ? 24 : 12} filled={tab === 'reels'} />
							<span class="tab-label" aria-hidden="true">Reels</span>
						</button>
					{/if}
				</div>
			{/if}
			{#if !canSeePosts(profile, shownFollow)}
				<div class="empty" role="status">
					<span class="empty-icon"><NavIcon name="lock" size={32} /></span>
					<p class="empty-title">This account is private</p>
					<p class="note">Only approved followers can see this user's posts.</p>
				</div>
			{:else if gridSnap}
				<div class="grid-wrap" class:pending={!gridSnap.loaded}>
					{#if gridSnap.hasEarlier}
						<div
							class="foot-row"
							class:floating={spacer > 0}
							style:transform={spacer > 0
								? `translateY(${Math.max(0, spacer - EARLIER_BAR)}px)`
								: null}
						>
							<button
								type="button"
								aria-disabled={gridSnap.status === 'loading' ? 'true' : undefined}
								onclick={() => gridSnap?.status !== 'loading' && grid?.loadEarlier()}
							>
								Load posts above
							</button>
						</div>
					{/if}
					{#if isSelf && (tiles.posts.length > 0 || deleteAlert)}
						<div role="alert" class="alert">
							{#if deleteAlert}<p>{deleteAlert}</p>{/if}
						</div>
					{/if}
					{#if !gridSnap.loaded}
						<ul class="sk-grid" aria-hidden="true">
							{#each Array.from({ length: 9 }, (_, i) => i) as i (i)}
								<li class="skeleton"></li>
							{/each}
						</ul>
					{:else if noPostsYet(gridSnap.loaded, gridSnap.ended, gridSnap.entries.length, isSelf ? tiles.posts.length : 0)}
						<div class="empty">
							<span class="empty-icon"><NavIcon name="camera" size={32} /></span>
							<p class="empty-title">No posts yet</p>
							{#if isSelf}
								<p class="note">
									<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
									<a href="/new">Share your first photo</a>
								</p>
							{/if}
							<p class="visually-hidden">No posts yet.</p>
						</div>
					{:else}
						<div bind:this={gridBox}>
							<PostGrid
								posts={tab === 'reels' ? shown.filter((p) => p.kind === 'reel') : shown}
								{spacer}
								lead={tab === 'reels' ? [] : lead}
								ondelete={(p) => void removeUnpublished(p)}
								deleting={tiles.deleting}
							/>
						</div>
					{/if}
				</div>
				{#key limit}
					<div class="foot-row" class:reserve={gridSnap.loaded && !gridSnap.ended} bind:this={foot}>
						{#if !gridSnap.ended}
							{@const failed = gridSnap.status === 'error' || gridSnap.status === 'waiting'}
							{@const busy = gridSnap.status === 'loading'}
							<!-- One button in every state, so focus stays on it from Try again to Loading. -->
							<div class="control">
								<button
									type="button"
									data-focus
									aria-busy={busy ? 'true' : undefined}
									onclick={() => !busy && (failed ? grid?.retry() : grid?.loadMore())}
								>
									{busy ? 'Loading…' : failed ? 'Try again' : 'Load more'}
								</button>
								{#if failed}
									<p class="note" role="alert">{feedMessage('profile', gridSnap.failure)}</p>
								{/if}
							</div>
						{/if}
					</div>
				{/key}
			{/if}
		</section>
	</div>
{/if}

<style>
	/* The profile is a column as wide as the feed, centred; its header is a grid so the same
	   markup serves the phone and the desktop. */
	.profile {
		max-inline-size: 935px;
		margin-inline: auto;
	}
	.head {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		grid-template-areas:
			'pic name'
			'pic counts'
			'about about'
			'actions actions';
		align-items: center;
		gap: var(--space-1) var(--space-4);
		padding: var(--space-3) var(--gutter) var(--space-3);
	}
	/* A phone: the username is in the bar, so the h1 stays for assistive technology only; the row of
	   buttons is under the bio. */
	.uname,
	.about {
		display: contents;
	}
	.uname h1 {
		position: absolute;
		inline-size: 1px;
		block-size: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	.display {
		grid-area: name;
		align-self: end;
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
	}
	.bio {
		grid-area: about;
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
	}
	.actions {
		grid-area: actions;
		gap: 6px;
		margin-block-start: var(--space-2);
	}
	/* The confirmation of Share profile: a short line over the tab bar, gone after three seconds. */
	.said {
		position: fixed;
		inset-inline: var(--gutter);
		inset-block-end: calc(var(--tabbar) + env(safe-area-inset-bottom) + var(--space-3));
		z-index: 20;
		inline-size: fit-content;
		max-inline-size: calc(100% - 2 * var(--gutter));
		margin-inline: auto;
		padding: var(--space-2) var(--space-4);
		border-radius: var(--radius-sm);
		background: var(--text);
		color: var(--bg);
		font-size: var(--text-chrome);
		font-weight: 600;
		text-align: center;
	}
	/* Always in the page, so assistive technology hears the text when it arrives; empty, it takes
	   no room and shows nothing. */
	.said:empty {
		padding: 0;
		opacity: 0;
		pointer-events: none;
	}
	@media (min-width: 768px) {
		.said {
			inset-block-end: var(--space-5);
		}
	}
	.pic {
		grid-area: pic;
	}
	.counts {
		grid-area: counts;
	}
	h1 {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		margin: 0;
		max-inline-size: 100%;
		font-size: 1.25rem;
		font-weight: 600;
		line-height: 1.25;
		overflow-wrap: anywhere;
	}
	h1 bdi {
		min-inline-size: 0;
	}
	h1:focus {
		outline: none;
	}
	.lock {
		display: inline-flex;
		color: var(--text-muted);
	}
	/* On a phone Follow and Message are two columns of one width and one height, 6 px apart; a flex
	   row would size them by the padding of the one and not the other. */
	.actions {
		display: grid;
		grid-auto-flow: column;
		grid-auto-columns: minmax(0, 1fr);
		align-items: center;
		min-inline-size: 0;
	}
	.actions :global(.follow-button),
	.btn {
		inline-size: 100%;
	}
	/* Follow and Message are one row of equal 32 px buttons; the hit area is carried to 44 px. */
	.actions :global(.follow-button) {
		min-block-size: 32px;
		min-inline-size: 0;
		padding-inline: var(--space-3);
		font-size: var(--text-chrome);
	}
	.actions :global(.follow-button)::after {
		inset: -6px 0;
	}
	.btn {
		position: relative;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: 32px;
		padding: 0 var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		border: 0;
		font-family: inherit;
		font-size: var(--text-chrome);
		font-weight: 600;
		line-height: var(--leading-chrome);
		text-decoration: none;
		cursor: pointer;
	}
	.btn::after {
		content: '';
		position: absolute;
		inset: -6px 0;
	}
	@media (hover: hover) {
		.btn:hover {
			background: var(--hairline);
		}
	}
	.icon-btn {
		display: inline-grid;
		place-items: center;
		flex: none;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--text);
		cursor: pointer;
	}
	.own-menu {
		position: relative;
	}
	.own {
		position: absolute;
		inset-inline-end: 0;
		inset-block-start: calc(100% + var(--space-1));
		z-index: 6;
		inline-size: 220px;
		margin: 0;
		padding: var(--space-2);
		list-style: none;
		border: 1px solid var(--hairline);
		border-radius: var(--radius);
		background: var(--surface);
		box-shadow: 0 4px 24px rgb(0 0 0 / 0.18);
	}
	.own[hidden] {
		display: none;
	}
	.own a {
		display: flex;
		align-items: center;
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border-radius: var(--radius-sm);
		color: var(--text);
		text-decoration: none;
	}
	@media (hover: hover) {
		.own a:hover {
			background: var(--placeholder);
		}
	}
	.menu-box {
		padding: 0 var(--gutter);
	}
	/* The ring: accent to amber when the story is new, grey once opened, nothing without one. */
	.ring {
		display: inline-grid;
		place-items: center;
		padding: 3px;
		border-radius: 50%;
		background: transparent;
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
	.ring.none {
		padding: 0;
	}
	.ring.none .gap {
		padding: 5px;
		background: none;
	}
	.display {
		margin: 0;
		font-weight: 600;
		overflow-wrap: anywhere;
	}
	.bio {
		margin: 0;
		overflow-wrap: anywhere;
		white-space: pre-line;
	}
	.counts {
		display: flex;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.counts li {
		display: flex;
		flex: 1;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		min-inline-size: 0;
		min-block-size: var(--touch);
		text-align: center;
	}
	.counts a {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		inline-size: 100%;
		min-block-size: var(--touch);
		color: var(--text);
		text-decoration: none;
	}
	.counts strong {
		font-size: var(--text-base);
		font-weight: 700;
	}
	.counts span {
		color: var(--text);
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
	}
	@media (hover: hover) {
		.counts a:hover span {
			text-decoration: underline;
		}
	}
	/* From 768 px the header is the desktop one: a 150 px picture, the name and buttons, the stats
	   in one row and the bio, all to its right. */
	@media (min-width: 768px) {
		.head {
			grid-template-columns: 220px minmax(0, 1fr);
			grid-template-areas:
				'pic uname'
				'pic counts'
				'pic about';
			align-items: start;
			gap: var(--space-4) var(--space-5);
			padding: var(--space-4) var(--space-4) var(--space-6, 44px);
		}
		.pic {
			justify-self: center;
		}
		.uname {
			display: flex;
			flex-direction: row;
			align-items: center;
			gap: var(--space-4);
			min-inline-size: 0;
			grid-area: uname;
		}
		.about {
			display: block;
			grid-area: about;
			min-inline-size: 0;
		}
		.uname h1 {
			position: static;
			inline-size: auto;
			block-size: auto;
			overflow: visible;
			clip-path: none;
			white-space: normal;
		}
		.display,
		.bio {
			grid-area: auto;
			font-size: inherit;
			line-height: inherit;
		}
		.actions {
			display: flex;
			grid-area: auto;
			flex: none;
			gap: var(--space-2);
			margin-block-start: 0;
		}
		.actions :global(.follow-button),
		.btn {
			inline-size: auto;
			min-inline-size: 7rem;
		}
		.counts {
			gap: var(--space-5);
			padding: 0;
			border: 0;
		}
		.counts li,
		.counts a {
			flex: none;
			flex-direction: row;
			gap: 0.3em;
			min-block-size: var(--touch);
		}
		.counts span {
			color: var(--text);
			font-size: var(--text-base);
		}
	}
	.posts {
		border-block-start: 1px solid var(--hairline);
	}
	.tabs {
		display: flex;
		justify-content: center;
		margin-block-start: -1px;
	}
	.tabs button {
		display: inline-grid;
		place-items: center;
		flex: 1 1 0;
		max-inline-size: 180px;
		min-block-size: var(--touch);
		padding: 0;
		border: 0;
		border-block-start: 1px solid transparent;
		background: none;
		color: var(--text-muted);
		cursor: pointer;
	}
	.tab-label {
		display: none;
	}
	@media (min-width: 768px) {
		.tabs {
			gap: var(--space-6);
		}
		.tabs button {
			grid-auto-flow: column;
			gap: var(--space-2);
			min-block-size: 52px;
			padding: 0 var(--space-2);
			flex: none;
		}
		.tab-label {
			display: inline;
			font-size: var(--text-sm);
			font-weight: 600;
			letter-spacing: 1px;
			text-transform: uppercase;
		}
	}
	.tabs button[aria-selected='true'] {
		border-block-start-color: var(--text);
		color: var(--text);
	}
	.alert p {
		margin: 0;
		padding: var(--space-3) var(--gutter);
	}
	.grid-wrap {
		position: relative;
	}
	/* Until the first page arrives the grid holds a screen of height, so nothing below it moves. */
	.pending {
		min-block-size: 100vh;
		min-block-size: 100dvh;
	}
	.sk-grid {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 2px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.sk-grid li {
		aspect-ratio: 1;
	}
	@media (min-width: 768px) {
		.sk-grid {
			gap: 4px;
		}
	}
	.skeleton-head {
		display: flex;
		align-items: center;
		gap: var(--space-4);
		padding: var(--space-4) var(--gutter);
	}
	.skeleton-head .pic {
		inline-size: 77px;
		block-size: 77px;
		border-radius: 50%;
	}
	.skeleton-head .line {
		flex: 1;
		block-size: 16px;
		border-radius: 8px;
	}
	/* While more posts may come, a screen of room below the grid keeps the page footer out of view.
	   The room is empty: it paints nothing, so its moving is no layout shift. */
	.reserve {
		align-items: flex-start;
		min-block-size: 100vh;
		min-block-size: 100dvh;
	}
	/* Placed by a transform, which moves it without a layout shift when the spacer changes. */
	.floating {
		position: absolute;
		inset-block-start: 0;
		inset-inline: 0;
	}
	.empty {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		padding: var(--space-6, 44px) var(--gutter);
		text-align: center;
	}
	.empty-icon {
		display: grid;
		place-items: center;
		inline-size: 64px;
		block-size: 64px;
		border: 2px solid var(--text);
		border-radius: 50%;
	}
	.empty-title {
		margin: var(--space-2) 0 0;
		font-size: var(--text-lg);
		font-weight: 600;
	}
	.note {
		margin: 0;
		color: var(--text-muted);
		text-align: center;
	}
	.note a {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		color: var(--accent);
		font-weight: 600;
		text-decoration: none;
	}
	.foot-row {
		display: flex;
		justify-content: center;
		padding: var(--space-4) var(--gutter);
		text-align: center;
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
	.control .note {
		padding: var(--space-3) 0 0;
	}
	.state {
		padding: var(--space-5) var(--gutter);
	}
	.state h1 {
		margin-block-end: var(--space-2);
	}
	.state p {
		margin: 0 0 var(--space-3);
	}
	.report-failed {
		margin: 0;
		padding: 0 var(--gutter);
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	button:not(.icon-btn):not(.btn):not([role='tab']) {
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button[aria-disabled='true'],
	button[aria-busy='true'] {
		cursor: default;
		opacity: 0.7;
	}
</style>
