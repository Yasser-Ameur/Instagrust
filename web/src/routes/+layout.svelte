<script lang="ts">
	import '../app.css';
	import { onDestroy, onMount, untrack, type Component, type Snippet } from 'svelte';
	import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import type { Meta } from '#lib/api/types.ts';
	import { endBoot, me, refreshMe, unconfirmed } from '#lib/auth/session.svelte.ts';
	import { PROFILE_UNAVAILABLE, announcer, openOwnProfile } from '#lib/offline_profile.ts';
	import { nav } from '#lib/nav.ts';
	import { activeHref, barButtons, phoneTabs, shellState } from '#lib/nav-filter.ts';
	import { isHome, isImmersive, ownsTopBar } from '#lib/page_bar.ts';
	import { homeTap } from '#lib/feed/home-tap.ts';
	import { keyboardSeen, type Seen } from '#lib/keyboard.ts';
	import { SETTLE_MS, resized, revealScroll } from '#lib/reveal.ts';
	import { SHORT_CLASS, screenLandscape, screenSide, watchWindowSize } from '#lib/window_size.ts';
	import { trackNavigation } from '#lib/feed/history.ts';
	import { keptMeta, shellMeta } from '#lib/meta.ts';
	import Footer from '#lib/components/Footer.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import { forgetUnread, unread, watchChatUnread, watchUnread } from '#lib/feed/unread.svelte.ts';

	let { children }: { children: Snippet } = $props();

	// index.html paints a copy of the header before any script runs (app.html); it goes now, in the
	// same task that inserts this header, so the two never show together.
	document.getElementById('boot')?.remove();

	let meta: Meta | null = $state(keptMeta());
	// GET /meta has answered or failed twice; until then a signed in bar holds a cell for Chat.
	let metaDone = $state(keptMeta() !== null);

	// With a session, the main navigation is a bar of five tabs at the foot of the screen below
	// 768 px, with New post and Notifications as buttons in the top bar, and a sidebar from 768 px
	// up. The bar, and on a touch screen the header, step aside while the on screen keyboard shows;
	// a field with focus alone, as with a hardware keyboard, keeps them in place.
	let typing = $state(false);
	let keyboard = $state(false);
	// Focus inside the bar keeps it in place, so a focused entry never becomes hidden.
	let inNav = $state(false);
	let tabs: HTMLElement | undefined = $state();
	let mainEl: HTMLElement | undefined = $state();
	let header: HTMLElement | undefined = $state();
	// A phone (under 768 px) lists five tabs; a wider screen lists every entry in its sidebar. The
	// list is chosen here, not hidden by a style, so the focus order is the order on screen and a
	// hidden entry is not read out. Without a window to ask, a phone.
	const PHONE = '(max-width: 767.98px)';
	let compact = $state(typeof window.matchMedia !== 'function' || window.matchMedia(PHONE).matches);
	const NOT_TEXT = new Set([
		'button',
		'checkbox',
		'color',
		'file',
		'image',
		'radio',
		'range',
		'reset',
		'submit'
	]);

	function takesText(target: EventTarget | null): boolean {
		if (!(target instanceof HTMLElement)) return false;
		if (target.isContentEditable) return true;
		if (target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement) return true;
		return target instanceof HTMLInputElement && !NOT_TEXT.has(target.type);
	}

	// The short screen layout of the forms is a class on the root element, from the window's width
	// and a believed height no keyboard can change (window_size.ts). It is set here, before any page
	// renders, so no form moves when it arrives. `--window-height` is that height, for sizes no
	// keyboard may change.
	// `window.orientation` is absent outside Safari and old mobile browsers.
	const landscape = () => screenLandscape(screen, (window as { orientation?: number }).orientation);
	const stopWindowSize = watchWindowSize(
		{
			width: () => window.innerWidth,
			height: () => window.innerHeight,
			landscape,
			screenHeight: () => screenSide(screen, landscape()),
			editing: () => takesText(document.activeElement),
			now: () => performance.now(),
			apply: (short, height) => {
				const root = document.documentElement;
				root.classList.toggle(SHORT_CLASS, short);
				root.style.setProperty('--window-height', `${height}px`);
			},
			on: (type, fn) => {
				const target = type === 'focusout' ? document : window;
				const listener = (e: Event) => fn(takesText(e.target));
				target.addEventListener(type, listener);
				return () => target.removeEventListener(type, listener);
			},
			later: (fn, ms) => {
				const id = setTimeout(fn, ms);
				return () => clearTimeout(id);
			}
		},
		SETTLE_MS
	);
	onDestroy(stopWindowSize);

	// The control that submits the field's form, when it has one on screen.
	function submitOf(field: HTMLElement): HTMLElement | null {
		const form = field.closest('form');
		const submit = form?.querySelector<HTMLElement>(
			'button[type="submit"], button:not([type]), input[type="submit"]'
		);
		return submit && submit.getClientRects().length > 0 ? submit : null;
	}

	onMount(() => {
		const phone = window.matchMedia?.(PHONE);
		const onPhone = () => (compact = phone?.matches ?? true);
		phone?.addEventListener('change', onPhone);
		onPhone();
		// The footer's version line waits for an idle moment, after the first paint.
		const later = window.requestIdleCallback ?? ((fn: () => void) => setTimeout(fn, 200));
		later(
			() =>
				void shellMeta().then((m) => {
					meta = m;
					metaDone = true;
				})
		);
		// The browser fires focusout while a render removes the focused element, so the state is
		// written after that render rather than inside it.
		const setTyping = (value: boolean, target: EventTarget | null) =>
			queueMicrotask(() => {
				typing = value;
				inNav = target instanceof Node && !!tabs?.contains(target);
			});
		// A render that removes the focused element drops focus to the body. The page itself moves
		// it to a sensible place when it can (focus.ts); whatever is still lost a frame later goes
		// to the main content, never the body.
		const onFocusOut = (e: FocusEvent) => {
			setTyping(takesText(e.relatedTarget), e.relatedTarget);
			const left = e.target;
			if (e.relatedTarget !== null || !(left instanceof Node)) return;
			requestAnimationFrame(() => {
				if (!left.isConnected && document.activeElement === document.body) {
					mainEl?.focus({ preventScroll: true });
				}
			});
		};
		const viewport = window.visualViewport;
		// The size of the visual viewport when the field took focus or was last revealed. It is read
		// only while a field has focus, never in a scroll or touch handler.
		let size = { width: 0, height: 0 };
		const sizeNow = () => ({ width: viewport?.width ?? 0, height: viewport?.height ?? 0 });
		// What the last measure of the keyboard saw, null when a field took focus with none shown.
		let seen: Seen | null = null;
		const measure = () => {
			if (!viewport) return;
			seen = keyboardSeen(
				seen,
				viewport.width,
				viewport.height * viewport.scale,
				window.innerHeight
			);
			keyboard = seen.shown;
		};
		let frame = 0;
		// Once a field has focus, and again when the keyboard opens or closes or the phone turns,
		// the field and its form's submit control are scrolled into what the keyboard leaves.
		const reveal = () => {
			cancelAnimationFrame(frame);
			frame = requestAnimationFrame(() => {
				const field = document.activeElement;
				if (!viewport || !takesText(field) || !(field instanceof HTMLElement)) return;
				size = sizeNow();
				const dy = revealScroll(
					{
						// A header stepping aside is on its way off screen and covers nothing, and beside the sidebar it
						// is only the mark in a corner.
						top: Math.max(
							viewport.offsetTop,
							keyboard || (shell.signedIn && !compact)
								? 0
								: (header?.getBoundingClientRect().bottom ?? 0)
						),
						bottom: viewport.offsetTop + viewport.height
					},
					field.getBoundingClientRect(),
					submitOf(field)?.getBoundingClientRect() ?? null
				);
				if (dy !== 0) window.scrollBy(0, dy);
			});
		};
		const onFocusIn = (e: FocusEvent) => {
			setTyping(takesText(e.target), e.target);
			if (!takesText(e.target)) return;
			// The height before any keyboard opens is the one a keyboard is measured against.
			if (!keyboard) seen = null;
			measure();
			reveal();
		};
		// A keyboard may open in several steps, so the reveal waits until the resizes settle.
		let settle: ReturnType<typeof setTimeout> | undefined;
		const onResize = () => {
			if (!viewport || (!typing && !keyboard)) return;
			measure();
			if (!typing) return;
			clearTimeout(settle);
			settle = setTimeout(() => {
				if (resized(size, sizeNow())) reveal();
			}, SETTLE_MS);
		};
		document.addEventListener('focusin', onFocusIn);
		document.addEventListener('focusout', onFocusOut);
		viewport?.addEventListener('resize', onResize);
		return () => {
			phone?.removeEventListener('change', onPhone);
			document.removeEventListener('focusin', onFocusIn);
			document.removeEventListener('focusout', onFocusOut);
			viewport?.removeEventListener('resize', onResize);
			cancelAnimationFrame(frame);
			clearTimeout(settle);
		};
	});

	// The first data of the screen the app opened on, asked for as it started, is for that visit
	// only (start_data.ts).
	beforeNavigate(endBoot);

	// The in app back control needs to know whether the previous history entry is in the app.
	afterNavigate(trackNavigation);

	const viewer = $derived(
		me.value ? { role: me.value.role, username: me.value.user.username } : null
	);
	// A browser signed in whose GET /me could not reach the server keeps the signed in chrome on
	// the app pages, with no identity in it: the bar shows, Sign in and Sign up do not, and the
	// profile entry, whose username is unknown, asks GET /me again and opens the profile once it
	// answers. The sign in and sign up pages keep their own header (nav-filter.ts).
	// The own profile is labelled Profile in every session state and at every width, so a session
	// confirmed again moves nothing; the username is the link's title, its accessible description.
	const pending = $derived(!!me.value?.pending_deletion_at);
	const shell = $derived(
		shellState(
			nav,
			viewer,
			unconfirmed.value,
			page.url.pathname,
			{ chat: meta?.chat_enabled === true },
			pending
		)
	);
	// Chat shows only where the server serves it, which GET /meta says after the first paint. Until
	// it answers, the bar keeps the cell Chat would take (a gap closed to hold seven entries), so
	// the answer moves nothing where chat is on.
	const chatPending = $derived(shell.signedIn && !metaDone);
	const entries = $derived(shell.entries);
	const listed = $derived(compact ? phoneTabs(entries) : entries);
	const startButtons = $derived(barButtons(entries, 'start'));
	const endButtons = $derived(barButtons(entries, 'end'));

	// What the shell's live region says: the retry message again after a tap on Profile that
	// still could not reach the server (offline_profile.ts).
	let notice = $state('');
	const live = announcer((text) => (notice = text));
	// A session confirmed again (any answer of GET /me) empties the region.
	$effect(() => {
		if (!unconfirmed.value) untrack(() => live.clear());
	});
	const tapProfile = () =>
		openOwnProfile({
			refresh: refreshMe,
			// eslint-disable-next-line svelte/no-navigation-without-resolve -- profileHref builds a checked profile path
			go: (href) => goto(href),
			live
		});
	const active = $derived(activeHref(entries, page.url.pathname));
	// A screen with a bar of its own takes the phone's logo bar's place; the reels pager runs full
	// screen with a black tab bar; the right column belongs to the home feed.
	const routeId = $derived(page.route?.id ?? null);
	const ownBar = $derived(shell.signedIn && ownsTopBar(routeId));
	const home = $derived(shell.signedIn && isHome(routeId));
	const immersive = $derived(shell.signedIn && isImmersive(routeId));

	// The sidebar's More menu and the right column load once the screen has a sidebar, so a phone,
	// and the pages without a session, do not fetch them.
	let More: Component | null = $state(null);
	let Rail: Component | null = $state(null);
	$effect(() => {
		if (!shell.signedIn || compact) return;
		void import('#lib/components/MoreMenu.svelte').then((m) => (More = m.default));
		void import('#lib/components/RightRail.svelte').then((m) => (Rail = m.default));
	});
	// The viewer's picture in the tab bar, the smallest rendition that fills it: a plain image, as
	// the tabs are on every page and a placeholder would only add code to each of them.
	const mine = $derived(me.value?.user ?? null);
	const mineSrc = $derived(
		mine?.avatar
			? (
					[...mine.avatar.renditions]
						.sort((a, b) => a.width - b.width)
						.find((r) => r.width >= 56) ?? mine.avatar.renditions.at(-1)
				)?.url
			: undefined
	);
	const mineInitial = $derived(
		(Array.from((mine?.display_name || mine?.username || '?').trim())[0] ?? '?').toLocaleUpperCase()
	);

	// The bell's dot: read while signed in, off while the notifications page is open.
	$effect(() => {
		if (!shell.signedIn) {
			forgetUnread();
			return;
		}
		return watchUnread(() => page.url.pathname.startsWith('/notifications'));
	});
	$effect(() => {
		if (page.url.pathname.startsWith('/notifications')) unread.notifications = false;
	});
	// The Chat tab's count: from the server's conversation list while no chat screen is open (the
	// screens report it themselves), once GET /meta says chat is served.
	$effect(() => {
		if (!shell.signedIn || meta?.chat_enabled !== true) return;
		return watchChatUnread(() => page.url.pathname.startsWith('/chat'));
	});

	const name = __PRODUCT_NAME__;
</script>

<svelte:head>
	<title>{name}</title>
	<meta name="apple-mobile-web-app-title" content={name} />
</svelte:head>

<a class="skip" href="#main">Skip to content</a>

<div class="app" class:signed-in={shell.signedIn} class:own-bar={ownBar} class:home class:immersive>
	<header class="bar" class:aside={keyboard} bind:this={header}>
		<div class="inner">
			<!-- eslint-disable svelte/no-navigation-without-resolve -- nav.ts holds plain strings -->
			{#if shell.signedIn}
				<!-- The phone's top bar: New post at its start; from 768 px the sidebar holds the entry. -->
				<ul class="actions start">
					{#each startButtons as entry (entry.label)}
						<li>
							<a
								href={entry.href}
								class="action"
								aria-current={active === entry.href ? 'page' : undefined}
							>
								<NavIcon name={entry.icon ?? 'new'} filled={active === entry.href} />
								<span class="visually-hidden">{entry.label}</span>
							</a>
						</li>
					{/each}
				</ul>
			{/if}
			<!-- eslint-enable svelte/no-navigation-without-resolve -->
			<a class="brand" href={resolve('/(app)')}>
				<svg class="mark" viewBox="0 0 512 512" aria-hidden="true">
					<linearGradient id="mark-bar" x1="0" y1="1" x2="1" y2="0">
						<stop offset="0" stop-color="#ffa62b" />
						<stop offset="0.5" stop-color="#f7620a" />
						<stop offset="1" stop-color="#d42e08" />
					</linearGradient>
					<rect width="512" height="512" rx="118" fill="url(#mark-bar)" />
					<g fill="none" stroke="#ffffff">
						<rect x="101" y="101" width="310" height="310" rx="86" stroke-width="31" />
						<circle cx="256" cy="256" r="72" stroke-width="31" />
					</g>
					<circle cx="347" cy="165" r="20" fill="#ffffff" />
				</svg>
				<span class="name">{name}</span>
			</a>
			<!-- eslint-disable svelte/no-navigation-without-resolve -- nav.ts holds plain strings, the profile path comes from profileHref, and the app has no base path -->
			{#if !shell.signedIn && entries.length > 0}
				<nav aria-label="Main">
					<ul>
						{#each entries as entry (entry.href)}
							<li>
								<a href={entry.href} aria-current={active === entry.href ? 'page' : undefined}>
									{entry.label}
								</a>
							</li>
						{/each}
					</ul>
				</nav>
			{:else if shell.signedIn}
				<!-- Notifications at the end of the phone's top bar, with Moderation before it for a moderator. -->
				<ul class="actions end">
					{#each endButtons as entry (entry.label)}
						<li>
							<a
								href={entry.href}
								class="action"
								aria-current={active === entry.href ? 'page' : undefined}
							>
								<NavIcon name={entry.icon ?? 'more'} filled={active === entry.href} />
								{#if entry.icon === 'notifications' && unread.notifications}
									<span class="dot" aria-hidden="true"></span>
								{/if}
								<span class="visually-hidden">
									{entry.label}{entry.icon === 'notifications' && unread.notifications
										? ', unread'
										: ''}
								</span>
							</a>
						</li>
					{/each}
				</ul>
			{/if}
			<!-- eslint-enable svelte/no-navigation-without-resolve -->
		</div>
	</header>

	<div class="stage">
		<main id="main" tabindex="-1" data-focus-fallback bind:this={mainEl}>
			{@render children()}
		</main>
		{#if home && Rail}<Rail />{/if}
	</div>

	<!-- eslint-disable svelte/no-navigation-without-resolve -- nav.ts holds plain strings, the profile path comes from profileHref, and the app has no base path -->
	{#if shell.signedIn}
		<!-- After the main content in the document and in tab order; the skip link comes first. On a phone
		     it is the five tabs at the foot of the screen, from 768 px the sidebar. -->
		<nav aria-label="Main" class="tabs" class:aside={keyboard && !inNav} bind:this={tabs}>
			<ul>
				{#each listed as entry (entry.label)}
					{#if chatPending && entry.self}
						<li class="held" aria-hidden="true"></li>
					{/if}
					<li>
						{#if entry.href === null}
							<button
								type="button"
								aria-disabled="true"
								aria-describedby="profile-unavailable"
								onclick={tapProfile}
							>
								{#if entry.icon}<NavIcon name={entry.icon} />{/if}
								<span class="label">{entry.label}</span>
							</button>
							<span id="profile-unavailable" class="visually-hidden">{PROFILE_UNAVAILABLE}</span>
						{:else}
							<a
								href={entry.href}
								aria-current={active === entry.href ? 'page' : undefined}
								title={entry.self && viewer ? viewer.username : undefined}
								onclick={(e) => {
									if (entry.href === '/' && active === '/' && homeTap()) e.preventDefault();
								}}
							>
								{#if entry.self && me.value}
									<span class="photo" class:ring={active === entry.href}>
										<span class="mini" aria-hidden="true">
											{#if mineSrc}
												<img src={mineSrc} alt="" width="26" height="26" decoding="async" />
											{:else}
												{mineInitial}
											{/if}
										</span>
									</span>
								{:else if entry.icon}
									<span class="glyph">
										<NavIcon name={entry.icon} filled={active === entry.href} />
										{#if entry.icon === 'notifications' && unread.notifications}
											<span class="dot" aria-hidden="true"></span>
										{/if}
										{#if entry.icon === 'chat' && unread.chat > 0}
											<span class="count" aria-hidden="true">
												{unread.chat > 99 ? '99+' : unread.chat}
											</span>
										{/if}
									</span>
								{/if}
								<span class="label">
									{entry.label}{entry.icon === 'notifications' && unread.notifications
										? ', unread'
										: entry.icon === 'chat' && unread.chat > 0
											? `, ${unread.chat} unread`
											: ''}
								</span>
							</a>
						{/if}
					</li>
				{/each}
			</ul>
			<div class="foot">
				{#if More}<More />{/if}
			</div>
		</nav>
	{/if}
	<!-- eslint-enable svelte/no-navigation-without-resolve -->

	<Footer {meta} />
	<p class="visually-hidden" role="status">{notice}</p>
</div>

<style>
	.skip {
		position: absolute;
		inset-inline-start: var(--gutter);
		inset-block-start: -100px;
		z-index: 10;
		padding: var(--space-3) var(--space-4);
		background: var(--surface);
		color: var(--text);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
	}
	.skip:focus {
		inset-block-start: var(--space-2);
	}
	.app {
		display: flex;
		flex-direction: column;
		min-height: 100vh;
		min-height: 100dvh;
		--side-w: 72px;
	}
	/* The header clears the notch and the rounded corners: viewport-fit=cover lets the page run
	   under them, so the insets pad it. */
	.bar {
		position: sticky;
		inset-block-start: 0;
		z-index: 5;
		padding-block-start: env(safe-area-inset-top);
		background: color-mix(in srgb, var(--bg) 92%, transparent);
		-webkit-backdrop-filter: blur(8px);
		backdrop-filter: blur(8px);
		box-shadow: 0 1px 0 var(--hairline);
	}
	.inner {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-4);
		max-width: calc(var(--column) + 2 * var(--gutter));
		margin: 0 auto;
		padding-block: var(--space-1);
		padding-inline: max(var(--gutter), env(safe-area-inset-left))
			max(var(--gutter), env(safe-area-inset-right));
	}
	.brand {
		flex: none;
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-height: var(--touch);
		min-width: var(--touch);
		color: var(--text);
		font-size: var(--text-lg);
		font-weight: 700;
		letter-spacing: -0.01em;
		text-decoration: none;
	}
	.mark {
		width: 24px;
		height: 24px;
	}
	nav {
		min-inline-size: 0;
	}
	nav ul {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: flex-end;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
	}
	nav :is(a, button) {
		display: inline-flex;
		align-items: center;
		min-height: var(--touch);
		min-width: var(--touch);
		justify-content: center;
		padding: 0 var(--space-3);
		color: var(--text-muted);
		font-weight: 500;
		text-decoration: none;
		border-radius: var(--radius-sm);
	}
	/* Hover is decoration only, for pointers that hover; a tap leaves no stuck state. */
	@media (hover: hover) {
		nav :is(a, button):hover {
			color: var(--text);
			background: var(--placeholder);
		}
	}
	nav a[aria-current='page'] {
		color: var(--text);
		box-shadow: inset 0 -2px 0 var(--accent);
	}

	/* The icon buttons of the phone's top bar. */
	.actions {
		display: flex;
		align-items: center;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.action {
		position: relative;
		display: inline-grid;
		place-items: center;
		min-inline-size: var(--touch);
		min-block-size: var(--touch);
		color: var(--text);
		border-radius: var(--radius-sm);
	}
	/* A dot says something is unread; the words say it as well, to a screen reader. */
	.dot {
		position: absolute;
		inset-block-start: -2px;
		inset-inline-end: -2px;
		inline-size: 9px;
		block-size: 9px;
		border-radius: 50%;
		background: var(--like);
		box-shadow: 0 0 0 2px var(--bg);
	}
	.actions.start {
		justify-self: start;
	}
	.actions.end {
		justify-self: end;
	}
	/* The cell held for Chat while GET /meta is out takes the room of its entry and draws nothing. */
	.held {
		min-inline-size: var(--touch);
	}
	.count {
		position: absolute;
		inset-block-start: -5px;
		inset-inline-start: 55%;
		min-inline-size: 17px;
		padding: 0 4px;
		border-radius: 999px;
		background: var(--like);
		color: #ffffff;
		font-size: 0.6875rem;
		font-weight: 700;
		line-height: 17px;
		text-align: center;
		box-shadow: 0 0 0 2px var(--bg);
	}

	/* The tab bar of a phone and the sidebar of a wider screen. */
	.tabs ul {
		flex-wrap: nowrap;
		gap: 0;
	}
	.tabs li {
		min-inline-size: 0;
	}
	.tabs :is(a, button) {
		color: var(--text);
		font: inherit;
		font-size: var(--text-base);
		border: 0;
		background: none;
		cursor: pointer;
	}
	/* The own profile while the session is unconfirmed is a button that looks as the links do. */
	.tabs button {
		/* The links' weight: the button turns into the profile link when the session is confirmed
		   again, and a label of another weight would change its width and move the row. */
		font: inherit;
		font-weight: 500;
	}
	/* Unavailable until the server answers: dimmed, the same size, so nothing moves. */
	.tabs button[aria-disabled='true'] {
		opacity: 0.6;
	}
	.glyph {
		position: relative;
		display: inline-grid;
	}
	.photo {
		display: inline-grid;
		margin-inline: -3px;
		padding: 2px;
		border-radius: 50%;
		box-shadow: 0 0 0 2px transparent;
	}
	.mini {
		display: inline-grid;
		place-items: center;
		inline-size: 26px;
		block-size: 26px;
		overflow: hidden;
		border-radius: 50%;
		background: var(--placeholder);
		color: var(--text-muted);
		font-size: 0.75rem;
		font-weight: 600;
		line-height: 1;
	}
	.mini img {
		display: block;
		inline-size: 100%;
		block-size: 100%;
		object-fit: cover;
	}
	.photo.ring {
		box-shadow: 0 0 0 2px var(--text);
	}
	.label {
		display: block;
		max-inline-size: 100%;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.foot {
		display: none;
	}
	/* The current entry is bold, with a filled icon, and the bar says so in the aria-current too. */
	.tabs a[aria-current='page'] {
		box-shadow: none;
		font-weight: 700;
	}
	.tabs a:active,
	.action:active {
		opacity: 0.6;
	}
	@media (prefers-reduced-motion: no-preference) {
		.tabs a,
		.tabs button,
		.action {
			transition:
				opacity var(--dur-press) var(--ease),
				transform var(--dur-press) var(--ease);
		}
		.tabs a:active :global(.icon),
		.action:active :global(.icon) {
			transform: scale(0.96);
		}
	}

	/* A phone: the top bar is slim and solid, the tabs sit at the foot. */
	@media (max-width: 767.98px) {
		.signed-in .bar {
			-webkit-backdrop-filter: none;
			backdrop-filter: none;
			background: var(--bg);
		}
		.signed-in .inner {
			display: grid;
			grid-template-columns: 1fr auto 1fr;
			padding-block: 0;
			block-size: var(--topbar);
		}
		/* A screen with a bar of its own carries that one bar, and starts flush under it. */
		.own-bar .bar {
			display: none;
		}
		.own-bar main,
		.home main {
			padding-block-start: 0;
		}
		/* The reels pager is black behind everything: the tabs are black with white icons. */
		.immersive .tabs {
			background: #000000;
			box-shadow: 0 -1px 0 #1f1f1f;
		}
		.immersive .tabs :is(a, button) {
			color: #ffffff;
		}
		.immersive .photo.ring {
			box-shadow: 0 0 0 2px #ffffff;
		}
		.immersive .count {
			box-shadow: 0 0 0 2px #000000;
		}
		.tabs {
			position: fixed;
			inset-inline: 0;
			inset-block-end: 0;
			z-index: 6;
			padding-block-end: env(safe-area-inset-bottom);
			padding-inline: env(safe-area-inset-left) env(safe-area-inset-right);
			background: var(--bg);
			box-shadow: 0 -1px 0 var(--hairline);
		}
		.tabs ul {
			display: grid;
			grid-auto-flow: column;
			grid-auto-columns: minmax(0, 1fr);
		}
		.tabs li {
			display: flex;
		}
		.tabs :is(a, button) {
			flex: 1;
			block-size: var(--tabbar);
			min-inline-size: 0;
			padding: 0;
			border-radius: 0;
		}
		.tabs .held {
			display: none;
		}
		/* Icon only: each label stays the entry's accessible name, read but not shown. */
		.tabs .label {
			position: absolute;
			width: 1px;
			height: 1px;
			overflow: hidden;
			clip-path: inset(50%);
			white-space: nowrap;
		}
		/* Stepping aside moves the bar off screen without changing any layout. */
		.tabs.aside {
			visibility: hidden;
			transform: translateY(100%);
		}
		/* The page ends above the bar, so the bar never covers the last of it. */
		.signed-in {
			padding-block-end: calc(var(--tabbar) + env(safe-area-inset-bottom));
		}
	}
	@media (max-width: 767.98px) and (prefers-reduced-motion: no-preference) {
		.tabs {
			transition:
				transform var(--dur-sheet) var(--ease),
				visibility var(--dur-sheet);
		}
	}

	/* From 768 px a signed in screen has a sidebar of 72 px, icons only, and from 1024 px of 244 px
	   with labels. The header carries only the mark, as the head of the sidebar. */
	@media (min-width: 768px) {
		.signed-in {
			padding-inline-start: var(--side-w);
		}
		.signed-in .bar {
			position: fixed;
			inset-block-start: 0;
			inset-inline-start: 0;
			inline-size: var(--side-w);
			block-size: 72px;
			padding: 0;
			background: none;
			-webkit-backdrop-filter: none;
			backdrop-filter: none;
			box-shadow: none;
			z-index: 7;
		}
		.signed-in .inner {
			justify-content: flex-start;
			max-width: none;
			margin: 0;
			block-size: 72px;
			padding-inline: var(--space-3);
		}
		.signed-in .actions {
			display: none;
		}
		.signed-in .inner {
			display: flex;
		}
		.signed-in .name {
			position: absolute;
			width: 1px;
			height: 1px;
			overflow: hidden;
			clip-path: inset(50%);
			white-space: nowrap;
		}
		.tabs {
			position: fixed;
			inset-block: 0;
			inset-inline-start: 0;
			z-index: 6;
			display: flex;
			flex-direction: column;
			inline-size: var(--side-w);
			padding: 72px var(--space-2) var(--space-4);
			border-inline-end: 1px solid var(--hairline);
			background: var(--bg);
		}
		.tabs ul {
			flex-direction: column;
			justify-content: flex-start;
			align-items: stretch;
			gap: var(--space-1);
			flex: 1;
		}
		.tabs :is(a, button) {
			inline-size: 100%;
			justify-content: center;
			gap: var(--space-4);
			min-block-size: 48px;
			padding: 0 var(--space-3);
			border-radius: var(--radius-sm);
		}
		.tabs .label {
			position: absolute;
			width: 1px;
			height: 1px;
			overflow: hidden;
			clip-path: inset(50%);
			white-space: nowrap;
		}
		.tabs .held {
			min-block-size: 48px;
		}
		.foot {
			display: block;
		}
		/* Placed at the foot, after the list. */
		.tabs.aside {
			visibility: visible;
			transform: none;
		}
	}
	@media (min-width: 1024px) {
		.app {
			--side-w: 244px;
		}
		.signed-in .name {
			position: static;
			width: auto;
			height: auto;
			overflow: visible;
			clip-path: none;
		}
		.signed-in .inner {
			padding-inline: var(--space-4);
		}
		.tabs :is(a, button) {
			justify-content: flex-start;
		}
		.tabs .label {
			position: static;
			width: auto;
			height: auto;
			clip-path: none;
		}
	}

	/* Signed out, the brand and three links share one line on a narrow phone, 8 px apart. If a
	   wider font still overflows, the links move together to a second row instead of splitting. */
	@media (max-width: 439.98px) {
		.app:not(.signed-in) .inner {
			flex-wrap: wrap;
			gap: 0 var(--space-2);
		}
		.app:not(.signed-in) .brand {
			font-size: 1.125rem;
		}
		.app:not(.signed-in) nav ul {
			flex-wrap: nowrap;
		}
		.app:not(.signed-in) nav a {
			padding: 0 var(--space-1);
			font-size: 0.875rem;
		}
	}
	/* Below 360 px the brand and the links do not fit in one line with that space between them:
	   the brand shows its mark alone, and its name stays the link's accessible name. */
	@media (max-width: 359.98px) {
		.app:not(.signed-in) .name {
			position: absolute;
			width: 1px;
			height: 1px;
			overflow: hidden;
			clip-path: inset(50%);
			white-space: nowrap;
		}
	}
	/* On a touch screen the header steps aside for the field and its submit control while the on
	   screen keyboard shows. A transform moves nothing else, so the page does not shift. */
	@media (pointer: coarse) {
		.bar.aside {
			visibility: hidden;
			transform: translateY(-100%);
		}
	}

	/* The page and the column beside it, centred in what the sidebar leaves. The page fills at least
	   a screen, so the footer starts below the fold and never moves up into view while the page is
	   still loading. */
	.stage {
		flex: 1;
		display: flex;
		justify-content: center;
		gap: var(--space-6);
		inline-size: 100%;
	}
	main {
		flex: 0 1 calc(var(--column) + 2 * var(--gutter));
		min-inline-size: 0;
		width: 100%;
		max-width: calc(var(--column) + 2 * var(--gutter));
		min-block-size: 100vh;
		min-block-size: 100dvh;
		margin: 0 auto;
		padding: var(--space-5) 0;
	}
	@media (min-width: 1160px) {
		.stage {
			padding-inline-end: var(--space-4);
		}
		main {
			margin: 0;
		}
	}
	main:focus {
		outline: none;
	}
	/* A wide page (a profile, a post's own page) takes the room a profile or two panes need and
	   leaves the right column out; it marks itself with .wide-page. */
	@media (min-width: 768px) {
		main:has(:global(.wide-page)) {
			flex-basis: calc(935px + 2 * var(--gutter));
			max-width: calc(935px + 2 * var(--gutter));
			margin-inline: auto;
		}
		.stage:has(:global(.wide-page)) :global(.rail) {
			display: none;
		}
	}
	/* The two pane chat (the inbox beside the open thread) takes the whole width the sidebar
	   leaves, with no padding of its own. */
	@media (min-width: 1024px) {
		.stage:has(:global(.split-page)) {
			padding-inline-end: 0;
		}
		main:has(:global(.split-page)) {
			flex: 1 1 auto;
			max-width: none;
			margin: 0;
			padding-block: 0;
		}
	}
</style>
