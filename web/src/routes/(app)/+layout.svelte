<script lang="ts">
	import { onMount, type Snippet } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { checkSession, ended, me, refreshMe } from '#lib/auth/session.svelte.ts';
	import { forgetHomeFeed } from '#lib/feed/home_slot.ts';
	import { forgetKeptGrid } from '#lib/feed/kept_grid.ts';
	import { loginHref, safeReturnPath } from '#lib/feed/links.ts';
	import { feedMessage } from '#lib/feed/messages.ts';
	import { clearKeyWarning, setKeyWarning } from '#lib/chat/own_key.svelte.ts';
	import { UpkeepHost } from '#lib/chat/upkeep_host.ts';
	import { retryWhenOnline } from '#lib/back_online.ts';
	import SecurityBanner from '#lib/components/SecurityBanner.svelte';
	import BackupNotice from '#lib/components/BackupNotice.svelte';

	// The signed in pages. A visitor without a session goes to sign in, carrying the path they
	// asked for when it is a checked path of this origin; the home page itself needs none, so a
	// signed out visitor at / lands on the plain sign in page. The auth pages are outside this
	// group. A sign out seen later (another tab, an ended session) drops the home feed and leaves.

	let { children }: { children: Snippet } = $props();

	// A session already known (a sign in just happened) shows the page while GET /me confirms it,
	// and a session that arrives later (a retry, another tab) replaces a failure shown before.
	let checked = $state(me.value !== null);
	let failure: unknown = $state(null);

	// The first check reuses the GET /me the app started with; Try again and a return of the
	// connection ask the server again.
	async function check(read: () => Promise<unknown> = refreshMe): Promise<void> {
		failure = null;
		try {
			await read();
			checked = true;
		} catch (e) {
			// Without an answer, a known session stays shown; an unknown one cannot be.
			if (me.value === null) failure = e;
			else checked = true;
		}
	}

	// The chat upkeep (rotation check, certificate renewal, key packages) runs at start and daily
	// while the signed in app is open. It is loaded after the page is shown, never prompts (what it
	// needs from the user it leaves as a state the devices page shows), and is stopped, and its
	// stop awaited, when the user signs out or another one signs in.
	const upkeep = new UpkeepHost(async (userId) => {
		const { startChatUpkeep } = await import('#lib/chat/upkeep.ts');
		return startChatUpkeep({
			userId,
			stepUp: async () => null,
			showKit: async () => false,
			onKeyWarning: (foreign) => setKeyWarning(userId, foreign)
		});
	});

	onMount(() => {
		void check(checkSession);
		// A failure shown while offline tries again once the connection comes back.
		const stopRetry = retryWhenOnline(window, () => failure !== null, check);
		return () => {
			stopRetry();
			void upkeep.sync(null);
		};
	});

	// An account scheduled for deletion has one screen, /pending, and no chat upkeep: the server
	// answers every other route with 403 until the restore. A restore from another tab shows the
	// signed in pages again through the GET /me the shell already repeats.
	$effect(() => {
		const id = checked && !me.value?.pending_deletion_at ? (me.value?.user.id ?? null) : null;
		if (id === null) clearKeyWarning();
		void upkeep.sync(id);
	});

	$effect(() => {
		if (!checked || !me.value?.pending_deletion_at) return;
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of this app
		void goto('/pending', { replaceState: true });
	});

	$effect(() => {
		if (!checked || me.value !== null) return;
		forgetHomeFeed();
		forgetKeptGrid();
		const here = page.url.pathname + page.url.search + page.url.hash;
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- loginHref builds /login with a checked same origin path
		void goto(loginHref(safeReturnPath(here, page.url.origin), ended.value), {
			replaceState: true
		});
	});
</script>

{#if failure && me.value === null}
	<section class="shell-error" role="alert">
		<p>{feedMessage('feed', failure)}</p>
		<button type="button" onclick={() => check()}>Try again</button>
	</section>
{:else if me.value?.pending_deletion_at}
	<p class="visually-hidden" role="status">Loading</p>
{:else if me.value}
	<SecurityBanner />
	<BackupNotice />
	{@render children()}
{:else}
	<p class="visually-hidden" role="status">Loading</p>
{/if}

<style>
	.shell-error {
		padding: var(--space-5) var(--gutter);
	}
	.shell-error p {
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
