<script lang="ts">
	import { onDestroy, onMount, tick } from 'svelte';
	import { ApiFailure } from '#lib/api/client.ts';
	import { api } from '#lib/api/client.ts';
	import type { Notification, PostView, Profile } from '#lib/api/types.ts';
	import Avatar from '#lib/components/Avatar.svelte';
	import FollowButton from '#lib/components/FollowButton.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import ThumbHashImage from '#lib/components/ThumbHashImage.svelte';
	import { foldLikes, groupNotifications } from '#lib/feed/notification_groups.ts';
	import { tileCover } from '#lib/feed/unpublished.ts';
	import { postPath, profilePath } from '#lib/start_data.ts';
	import { currentTime, postTime } from '#lib/post_time.svelte.ts';
	import { profileHref, postHref } from '#lib/feed/links.ts';
	import { feedMessage } from '#lib/feed/messages.ts';
	import {
		MAX_ITEMS,
		NotificationsPoll,
		fetchNotifications,
		markNotificationsRead,
		type PollSnapshot
	} from '#lib/feed/notifications.ts';
	import PageBar from '#lib/components/PageBar.svelte';
	import { focusInside, landFocus } from '#lib/focus.ts';

	// The notifications list, polled every 60 seconds and on focus while the tab is visible; seeing
	// it marks everything up to the newest one read (DESIGN 4.4.3).

	const poll = new NotificationsPoll({
		fetchPage: fetchNotifications,
		markRead: markNotificationsRead,
		doc: document,
		win: window
	});
	let snap: PollSnapshot = $state.raw(poll.snapshot);
	let section: HTMLElement | undefined = $state();
	let heading: HTMLElement | undefined = $state();
	let foot: HTMLElement | undefined = $state();
	// A render that removes the focused control (Try again, Load more) moves focus on: to the first
	// older notification that came in, else to the heading.
	const stop = poll.subscribe(async (s) => {
		const had = focusInside(section);
		const from = snap.items.length;
		const older = s.items.length > from && from > 0 && focusInside(foot);
		snap = s;
		await tick();
		const items = section?.querySelectorAll<HTMLElement>('ul > li');
		landFocus(had, older ? (items?.[from] ?? null) : null, foot?.querySelector('button'), heading);
	});

	onMount(() => poll.start());
	onDestroy(() => {
		poll.stop();
		stop();
	});

	// What happened, after the actor's name when there is one.
	const WHAT: Record<Notification['kind'], string> = {
		like: 'liked your post.',
		comment: 'commented on your post.',
		follow: 'started following you.',
		follow_request: 'asked to follow you.',
		follow_approved: 'approved your follow request.',
		statement: 'We made a moderation decision about your content.',
		report_decision: 'Your report has a decision.'
	};

	function link(n: Notification): string | null {
		if ((n.kind === 'like' || n.kind === 'comment') && n.post_id) return postHref(n.post_id);
		if (
			n.actor &&
			(n.kind === 'follow' || n.kind === 'follow_request' || n.kind === 'follow_approved')
		) {
			return profileHref(n.actor.username);
		}
		return null;
	}

	// How old each notification is, read again as the clock ticks (post_time.svelte.ts).
	const now = $derived(currentTime());

	const withActor = (n: Notification) =>
		n.actor !== null && n.kind !== 'statement' && n.kind !== 'report_decision';

	const groups = $derived(groupNotifications(snap.items, now));
	const requests = $derived(snap.items.filter((n) => n.kind === 'follow_request' && n.actor));

	// What the right side of a row shows: the post a like or comment is about, and for a follow
	// whether the viewer follows that person back. Both are read once per post or person, for the
	// first rows only, and a row shows nothing there until the answer is in.
	const LOOKUPS = 40;
	let posts: Record<string, PostView | null> = $state({});
	let follows: Record<string, Profile['relationship'] | null> = $state({});
	const asked: Record<string, true> = {};
	$effect(() => {
		let budget = LOOKUPS;
		for (const n of snap.items) {
			if (budget-- <= 0) break;
			if ((n.kind === 'like' || n.kind === 'comment') && n.post_id) {
				const key = `p:${n.post_id}`;
				if (asked[key]) continue;
				asked[key] = true;
				const id = n.post_id;
				api<PostView>('GET', postPath(id)).then(
					(p) => (posts[id] = p),
					() => (posts[id] = null)
				);
			} else if (n.kind === 'follow' && n.actor) {
				const key = `u:${n.actor.username}`;
				if (asked[key]) continue;
				asked[key] = true;
				const name = n.actor.username;
				api<Profile>('GET', profilePath(name)).then(
					(p) => (follows[name] = p.relationship),
					() => (follows[name] = null)
				);
			}
		}
	});
</script>

<svelte:head>
	<title>Notifications · {__PRODUCT_NAME__}</title>
</svelte:head>

<!-- A wait for Retry-After needs no button: the poll asks again by itself once it is over. -->
{#snippet failed(failure: unknown)}
	<div class="note" role="alert">
		<p>{feedMessage('notifications', failure)}</p>
		{#if !(failure instanceof ApiFailure && failure.code === 'rate_limited')}
			<button type="button" onclick={() => poll.retry()}>Try again</button>
		{/if}
	</div>
{/snippet}

{#snippet row(n: Notification, others: Notification[] = [])}
	{@const href = link(n)}
	{@const at = postTime(n.created_at, now)}
	{@const cover = n.post_id ? tileCover(posts[n.post_id]?.media[0]) : null}
	{@const rel = n.kind === 'follow' && n.actor ? follows[n.actor.username] : undefined}
	<li class="row" class:unread={!n.read} tabindex="-1">
		{#snippet text()}
			{#if !n.read}<span class="visually-hidden">New: </span>{/if}
			{#if withActor(n) && n.actor && others.length > 0}
				<bdi class="actor">{n.actor.username}</bdi>{others.length === 1 ? ' and ' : ', '}<bdi
					class="actor"
				>
					{others[0].actor?.username}
				</bdi>{others.length > 1
					? ` and ${others.length - 1} ${others.length === 2 ? 'other' : 'others'}`
					: ''}
				{WHAT[n.kind]}
			{:else if withActor(n) && n.actor}
				<bdi class="actor">{n.actor.username}</bdi>
				{WHAT[n.kind]}
			{:else}
				{WHAT[n.kind] ?? ''}
			{/if}
			{#if at}<time datetime={at.datetime} title={at.title}>{at.text}</time>{/if}
		{/snippet}
		{#if n.actor && withActor(n) && others.length > 0 && others[0].actor}
			<span class="pair">
				<Avatar user={n.actor} size={32} />
				<Avatar user={others[0].actor} size={32} />
			</span>
		{:else if n.actor && withActor(n)}
			<Avatar user={n.actor} size={44} />
		{:else}
			<span class="plain"><NavIcon name="info" size={22} /></span>
		{/if}
		{#if href}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by postHref or profileHref from checked values -->
			<a {href} class="what"><span class="line">{@render text()}</span></a>
		{:else}
			<span class="what"><span class="line">{@render text()}</span></span>
		{/if}
		<!-- One column of one width on every row, so every sentence wraps at the same place. -->
		<span class="end">
			{#if cover}
				<span class="thumb"><ThumbHashImage image={cover} alt="" sizes="44px" /></span>
			{:else if n.kind === 'follow' && n.actor && rel}
				{#key n.actor.id}
					<FollowButton
						userId={n.actor.id}
						username={n.actor.username}
						initial={rel.following}
						optimistic={!n.actor.is_private}
					/>
				{/key}
			{/if}
		</span>
	</li>
{/snippet}

<section class="notes" aria-labelledby="notes-title" bind:this={section}>
	<PageBar
		heading
		title="Notifications"
		titleId="notes-title"
		focusable
		back=""
		bind:titleEl={heading}
	/>
	{#if snap.failure && !snap.loaded}
		{@render failed(snap.failure)}
	{:else if snap.loaded && snap.items.length === 0}
		<p class="note">No notifications yet.</p>
	{:else if !snap.loaded}
		<p class="visually-hidden" role="status">Loading</p>
		<ul class="sk" aria-hidden="true">
			{#each Array.from({ length: 6 }, (_, i) => i) as i (i)}
				<li><span class="skeleton av"></span><span class="skeleton ln"></span></li>
			{/each}
		</ul>
	{/if}

	{#if requests.length > 0 && requests[0].actor}
		<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
		<a class="requests" href="/settings/privacy">
			<Avatar user={requests[0].actor} size={44} />
			<span class="req-text">
				<strong>Follow requests</strong>
				<span class="muted">
					<bdi>{requests[0].actor.username}</bdi>{requests.length > 1
						? ` and ${requests.length - 1} ${requests.length === 2 ? 'other' : 'others'}`
						: ''}
				</span>
			</span>
			<NavIcon name="chevron" size={20} />
		</a>
	{/if}

	{#each groups as group (group.label)}
		<h2>{group.label}</h2>
		<ul>
			{#each foldLikes(group.items) as r (r.lead.id)}
				{@render row(r.lead, r.others)}
			{/each}
		</ul>
	{/each}

	{#if snap.loaded && snap.failure}
		{@render failed(snap.failure)}
	{/if}
	{#if snap.full}
		<p class="note">
			This list shows your {MAX_ITEMS.toLocaleString()} most recent notifications. Older ones are not
			shown.
		</p>
	{:else if snap.hasOlder}
		<div class="foot" bind:this={foot}>
			<button
				type="button"
				aria-busy={snap.loadingOlder ? 'true' : undefined}
				onclick={() => !snap.loadingOlder && poll.loadOlder()}
			>
				{snap.loadingOlder ? 'Loading…' : 'Load more'}
			</button>
		</div>
	{/if}
</section>

<style>
	h2 {
		margin: var(--space-3) 0 var(--space-1);
		padding: 0 var(--gutter);
		font-size: var(--text-base);
		font-weight: 700;
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.row {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: 60px;
		padding: var(--space-1) var(--gutter);
	}
	.row.unread {
		background: color-mix(in srgb, var(--accent) 7%, var(--bg));
	}
	.pair {
		position: relative;
		flex: none;
		inline-size: 44px;
		block-size: 44px;
	}
	.pair :global(.avatar:first-child),
	.pair > :global(*:first-child) {
		position: absolute;
		inset-block-start: 0;
		inset-inline-start: 0;
	}
	.pair > :global(*:last-child) {
		position: absolute;
		inset-block-end: 0;
		inset-inline-end: 0;
		box-shadow: 0 0 0 2px var(--bg);
		border-radius: 50%;
	}
	.plain {
		display: grid;
		place-items: center;
		flex: none;
		inline-size: 44px;
		block-size: 44px;
		border-radius: 50%;
		background: var(--placeholder);
		color: var(--text-muted);
	}
	.what {
		flex: 1;
		min-inline-size: 0;
		padding-block: var(--space-2);
		color: var(--text);
		font-size: var(--text-chrome);
		line-height: var(--leading-chrome);
		overflow-wrap: anywhere;
	}
	a.what {
		text-decoration: none;
	}
	/* Hover is decoration only, for pointers that hover; a tap leaves no stuck state. */
	@media (hover: hover) {
		a.what:hover .actor {
			text-decoration: underline;
		}
	}
	/* The link takes the whole row's height as its hit area. Its words are one run of text: the
	   name, the sentence and then the time, which wraps with them. */
	a.what {
		display: flex;
		align-items: center;
		min-block-size: var(--touch);
	}
	.line {
		display: block;
		min-inline-size: 0;
	}
	.actor {
		font-weight: 600;
	}
	/* The time is not broken: "3 min" goes to the next line whole. */
	time {
		color: var(--text-muted);
		white-space: nowrap;
	}
	/* The right column: a thumbnail or the Follow button, 88 px wide on every row, the button 32 px
	   tall with its hit area carried to 44 px. */
	.end {
		display: flex;
		flex: none;
		align-items: center;
		justify-content: flex-end;
		inline-size: 88px;
	}
	.end :global(.follow) {
		inline-size: 100%;
	}
	.end :global(.follow-button) {
		inline-size: 100%;
		min-block-size: 32px;
		min-inline-size: 0;
		padding: 0 var(--space-2);
		font-size: var(--text-chrome);
		font-weight: 600;
		line-height: var(--leading-chrome);
	}
	.end :global(.follow-button)::after {
		inset: -6px 0;
	}
	.thumb {
		display: block;
		flex: none;
		position: relative;
		inline-size: 44px;
		block-size: 44px;
		overflow: hidden;
		border-radius: 4px;
		background: var(--placeholder);
	}
	.requests {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: 64px;
		padding: var(--space-2) var(--gutter);
		color: var(--text);
		text-decoration: none;
	}
	.req-text {
		display: flex;
		flex: 1;
		flex-direction: column;
		min-inline-size: 0;
	}
	.muted {
		color: var(--text-muted);
		font-size: var(--text-chrome);
	}
	.sk {
		padding-block: var(--space-2);
	}
	.sk li {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding: var(--space-2) var(--gutter);
	}
	.sk .av {
		inline-size: 44px;
		block-size: 44px;
		border-radius: 50%;
	}
	.sk .ln {
		flex: 1;
		block-size: 14px;
		border-radius: 7px;
	}
	.note {
		margin: 0;
		padding: var(--space-4) var(--gutter);
		color: var(--text-muted);
	}
	.note p {
		margin: 0 0 var(--space-3);
	}
	.foot {
		padding: var(--space-4) var(--gutter);
		text-align: center;
	}
	button {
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
</style>
