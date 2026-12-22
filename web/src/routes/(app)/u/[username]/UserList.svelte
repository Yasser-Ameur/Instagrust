<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import { page } from '$app/state';
	import { ApiFailure, api } from '#lib/api/client.ts';
	import type { Page, Profile, UserBrief } from '#lib/api/types.ts';
	import { isId, isUsername, profileHref } from '#lib/feed/links.ts';
	import { feedMessage } from '#lib/feed/messages.ts';
	import BackLink from '#lib/feed/BackLink.svelte';
	import NotFound from '#lib/feed/NotFound.svelte';
	import UserRow from '#lib/feed/UserRow.svelte';
	import { me } from '#lib/auth/session.svelte.ts';
	import { focusInside, landFocus } from '#lib/focus.ts';
	import { QUIET_MS } from '#lib/safety/guard.ts';
	import { FollowerRemoval } from '#lib/safety/followers.ts';
	import { FOLLOWERS_TEXT } from '#lib/safety/sentences.ts';

	// A profile's followers or the users it follows (DESIGN 4.4.3), page by page with the server's
	// cursor, one request at a time. The list keeps at most 500 users; past that it says so.
	type Props = { which: 'followers' | 'following' };

	let { which }: Props = $props();

	const MAX_USERS = 500;

	let owner = $state<Profile | null>(null);
	let users: UserBrief[] = $state.raw([]);
	let cursor: string | null = null;
	let loaded = $state(false);
	let ended = $state(false);
	let busy = $state(false);
	let notFound = $state(false);
	let failure: unknown = $state(null);
	let controller: AbortController | null = null;
	let foot: HTMLElement | undefined = $state();
	let list: HTMLElement | undefined = $state();
	let endNote: HTMLElement | undefined = $state();

	const username = $derived(page.params.username ?? '');
	const title = $derived(which === 'followers' ? 'Followers' : 'Following');

	async function more(): Promise<void> {
		if (busy || ended || !owner || !isId(owner.user.id)) return;
		busy = true;
		failure = null;
		const had = focusInside(foot);
		const from = users.length;
		const c = (controller = new AbortController());
		try {
			const q = cursor === null ? '' : `?cursor=${encodeURIComponent(cursor)}`;
			const p = await api<Page<UserBrief>>(
				'GET',
				`/users/${owner.user.id}/${which}${q}`,
				undefined,
				{
					signal: c.signal
				}
			);
			if (c.signal.aborted) return;
			const seen = new Set(users.map((u) => u.id));
			const fresh = (Array.isArray(p.items) ? p.items : []).filter((u) => !seen.has(u.id));
			users = [...users, ...fresh].slice(0, MAX_USERS);
			cursor = typeof p.next_cursor === 'string' ? p.next_cursor : null;
			ended = cursor === null || users.length >= MAX_USERS;
			loaded = true;
			// Focus that was on Load more moves to the first user of the new page, or to the
			// sentence that ends the list.
			await tick();
			landFocus(
				had,
				list?.querySelectorAll<HTMLElement>(':scope > li a')[from] ?? null,
				endNote,
				foot?.querySelector('button')
			);
		} catch (e) {
			if (c.signal.aborted) return;
			if (e instanceof ApiFailure && e.status === 404) notFound = true;
			else failure = e;
		} finally {
			if (controller === c) busy = false;
		}
	}

	async function start(name: string): Promise<void> {
		controller?.abort();
		owner = null;
		users = [];
		cursor = null;
		loaded = false;
		ended = false;
		busy = false;
		notFound = false;
		failure = null;
		if (!isUsername(name)) {
			notFound = true;
			return;
		}
		const c = (controller = new AbortController());
		try {
			owner = await api<Profile>(
				'GET',
				`/users/by-username/${encodeURIComponent(name)}`,
				undefined,
				{
					signal: c.signal
				}
			);
		} catch (e) {
			if (c.signal.aborted) return;
			if (e instanceof ApiFailure && e.status === 404) notFound = true;
			else failure = e;
			return;
		}
		await more();
	}

	$effect(() => {
		const name = username;
		untrack(() => void start(name));
	});

	onDestroy(() => controller?.abort());

	const back = $derived(owner ? profileHref(owner.user.username) : null);

	// On the own list of followers each row can be removed. A removed row stays where it is and
	// says Removed, and while a call runs, and for half a second after, every button ignores taps
	// (aria-disabled), so the list never moves under a second tap.
	const own = $derived(which === 'followers' && !!owner && owner.user.id === me.value?.user.id);
	let removedIds: string[] = $state([]);
	let removing: string | null = $state(null);
	let removeStatus = $state('');
	let removeError = $state('');
	let locked = $state(false);
	let timer: ReturnType<typeof setTimeout> | undefined;
	const removal = new FollowerRemoval(undefined, () => {
		removedIds = users.filter((u) => removal.isRemoved(u.id)).map((u) => u.id);
		removing = users.find((u) => removal.isBusy(u.id))?.id ?? null;
		removeStatus = removal.status;
		removeError = removal.error;
		locked = removal.locked();
		clearTimeout(timer);
		const wait = removal.holdMs();
		if (wait > 0 && wait !== Infinity) {
			const limited = wait > QUIET_MS;
			timer = setTimeout(() => {
				locked = removal.locked();
				if (limited) removeError = '';
			}, wait + 20);
		}
	});
	onDestroy(() => clearTimeout(timer));

	async function remove(user: UserBrief): Promise<void> {
		if (removal.locked()) return;
		await removal.remove(user.id, user.username, (words) => window.confirm(words));
		await tick();
		list?.querySelector<HTMLElement>(`[data-id="${user.id}"]`)?.focus({ preventScroll: true });
	}
</script>

<svelte:head>
	<title>{title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<BackLink parent={(isUsername(username) && profileHref(username)) || undefined} />

{#if notFound}
	<NotFound />
{:else}
	<section class="list" aria-labelledby="list-title">
		<h1 id="list-title">{title}</h1>
		{#if owner && back}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by profileHref from a checked username -->
			<p class="owner"><a href={back}><bdi>{owner.user.username}</bdi></a></p>
		{/if}
		{#if loaded && users.length === 0}
			<p class="note">
				{which === 'followers' ? 'No followers yet.' : 'Not following anyone yet.'}
			</p>
		{/if}
		{#if own}
			<div class="live">
				<p class="status" role="status">{removeStatus}</p>
				<div role="alert">
					{#if removeError}<p class="err">{removeError}</p>{/if}
				</div>
			</div>
		{/if}
		<ul class="users" bind:this={list}>
			{#each users as user (user.id)}
				<UserRow {user}>
					{#snippet actions()}
						{#if own}
							{#if removedIds.includes(user.id)}
								<span class="removed">{FOLLOWERS_TEXT.settled}</span>
							{:else}
								<button
									type="button"
									class="remove"
									aria-label="{FOLLOWERS_TEXT.remove} {user.username}"
									aria-busy={removing === user.id ? 'true' : undefined}
									aria-disabled={locked || removing === user.id ? 'true' : undefined}
									onclick={() => void remove(user)}
								>
									{FOLLOWERS_TEXT.remove}
								</button>
							{/if}
						{/if}
					{/snippet}
				</UserRow>
			{/each}
		</ul>
		{#if users.length >= MAX_USERS}
			<p class="note" tabindex="-1" bind:this={endNote}>
				This list shows the first {MAX_USERS.toLocaleString()} users.
			</p>
		{/if}
		{#if failure || (owner && loaded && !ended)}
			<!-- Shown once the first page is in, so it does not appear above the list and move. One
			     button in every state, so focus stays on it from Try again to Loading. -->
			<div class="foot" role={failure ? 'alert' : undefined} bind:this={foot}>
				{#if failure}<p class="note">{feedMessage('list', failure)}</p>{/if}
				<button
					type="button"
					aria-busy={busy ? 'true' : undefined}
					onclick={() => !busy && (owner ? more() : start(username))}
				>
					{busy ? 'Loading…' : failure ? 'Try again' : 'Load more'}
				</button>
			</div>
		{/if}
	</section>
{/if}

<style>
	.list h1 {
		margin: 0 var(--gutter) var(--space-1);
		font-size: var(--text-lg);
	}
	.owner {
		margin: 0 var(--gutter) var(--space-3);
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.owner a {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
	}
	.users {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	/* The sentences of the live regions take no room in the page: one arriving shows as a note fixed
	   above the bottom bar, so nothing under the owner link is reserved and nothing moves. */
	.live {
		position: fixed;
		inset-inline: var(--gutter);
		inset-block-end: calc(max(var(--bar-stuck), env(safe-area-inset-bottom)) + var(--space-3));
		z-index: 20;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		max-inline-size: var(--column);
		margin-inline: auto;
		pointer-events: none;
	}
	.live p {
		margin: 0;
		font-size: var(--text-sm);
	}
	.live p:not(:empty) {
		padding: var(--space-3) var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
		color: var(--text);
		box-shadow: 0 4px 16px rgb(0 0 0 / 0.2);
	}
	.live .err:not(:empty) {
		color: var(--accent);
		font-weight: 600;
	}
	.removed {
		display: flex;
		flex-shrink: 0;
		align-items: center;
		min-block-size: var(--touch);
		color: var(--text-muted);
		font-weight: 600;
	}
	.remove {
		flex-shrink: 0;
	}
	.remove[aria-disabled='true'] {
		opacity: 0.55;
		cursor: not-allowed;
	}
	.note {
		margin: 0;
		padding: var(--space-4) var(--gutter);
		color: var(--text-muted);
	}
	.foot {
		padding: var(--space-4) var(--gutter);
		text-align: center;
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
