<script lang="ts">
	import { setChatUnread } from '#lib/feed/unread.svelte.ts';
	import { ActionGuard } from '#lib/safety/guard.ts';
	import { chatState, openChat, sentence } from '#lib/chat/controller.svelte.ts';
	import type { ConvItem } from '#lib/chat/conversations.ts';
	import GroupBadge from '#lib/components/GroupBadge.svelte';
	import InstantsEntry from '#lib/components/InstantsEntry.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import NoteTray from '#lib/components/NoteTray.svelte';
	import PageBar from '#lib/components/PageBar.svelte';
	import { GROUP, WORDS } from '#lib/chat/words.ts';
	import { listTitle } from '#lib/chat/hidden_partner.ts';

	// The conversation list: requests first, with Accept and Decline, then the open conversations
	// and the closed ones, newest first. Rows keep their height whatever a call is doing, a tap
	// while a call runs (and for half a second after) is ignored, and the list shows a page of 30
	// rows at a time.
	const PAGE = 30;

	// The inbox is the chat screen on a phone and the start side pane from 1024 px; `heading` is
	// false while a thread beside it holds the page's h1.
	let { heading = true }: { heading?: boolean } = $props();

	let items: ConvItem[] = $state.raw([]);
	let loaded = $state(false);
	let shown = $state(PAGE);
	let failure = $state('');
	let busy = $state('');
	const guard = new ActionGuard();
	// The compose button opens a small menu with the two ways to start a chat.
	let composeOpen = $state(false);
	let composeBox: HTMLElement | undefined = $state();
	function composeKey(e: KeyboardEvent): void {
		if (composeOpen && e.key === 'Escape') {
			composeOpen = false;
			composeBox?.querySelector('button')?.focus();
		}
	}
	function composeOutside(e: PointerEvent): void {
		if (composeOpen && !composeBox?.contains(e.target as Node)) composeOpen = false;
	}

	const userId = $derived(chatState.userId ?? '');
	const requests = $derived(items.filter((i) => i.request && !i.closed));
	const rest = $derived(
		items.filter((i) => !i.request || i.closed).sort((a, b) => b.lastSeq - a.lastSeq)
	);

	// The Chat tab's badge counts what this list shows as new: the requests and the unread chats.
	$effect(() => {
		if (loaded) setChatUnread(requests.length + rest.filter((i) => i.unread).length);
	});

	async function load(): Promise<void> {
		try {
			items = await openChat(userId).list();
			failure = '';
		} catch (e) {
			failure = sentence(e);
		}
		loaded = true;
	}

	$effect(() => {
		void chatState.version;
		void load();
	});

	async function act(id: string, what: 'accept' | 'decline'): Promise<void> {
		if (!guard.begin()) return;
		busy = id;
		try {
			await openChat(userId)[what](id);
			failure = '';
		} catch (e) {
			failure = sentence(e);
		} finally {
			guard.end();
			busy = '';
			await load();
		}
	}
</script>

<svelte:window onkeydown={composeKey} onpointerdown={composeOutside} />

<PageBar {heading} align="start" title="Messages" titleId="messages-title">
	{#snippet end()}
		<span class="compose" bind:this={composeBox}>
			<button
				class="bar-button"
				type="button"
				aria-haspopup="true"
				aria-expanded={composeOpen}
				aria-controls="compose-list"
				onclick={() => (composeOpen = !composeOpen)}
			>
				<NavIcon name="compose" />
				<span class="visually-hidden">Start a chat</span>
			</button>
			<ul id="compose-list" class="starts" aria-label="Start a chat" hidden={!composeOpen}>
				<!-- eslint-disable svelte/no-navigation-without-resolve -- fixed app paths -->
				<li><a class="new" href="/chat/new">New message</a></li>
				<li><a class="new" href="/chat/new/group">{GROUP.newGroup}</a></li>
				<!-- eslint-enable svelte/no-navigation-without-resolve -->
			</ul>
		</span>
	{/snippet}
</PageBar>

<NoteTray />

<InstantsEntry />

<p class="problem" role="alert">{failure}</p>

{#if loaded && items.length === 0 && !failure}
	<p class="empty">No conversations yet. Start one with New message.</p>
{/if}

{#if requests.length}
	<h2>Requests</h2>
	<ul>
		{#each requests as c (c.id)}
			<li class="row request">
				<GroupBadge names={c.others} size={56} />
				<div class="text">
					<strong><bdi>{c.name}</bdi></strong>
					<span class="preview">{c.isDirect ? c.preview : GROUP.invitation}</span>
				</div>
				<div class="buttons">
					<button
						type="button"
						aria-label={`Accept ${c.isDirect ? 'the request from' : 'the group'} ${c.name}`}
						disabled={busy === c.id}
						onclick={() => act(c.id, 'accept')}
					>
						Accept
					</button>
					<button
						type="button"
						aria-label={`Decline ${c.isDirect ? 'the request from' : 'the group'} ${c.name}`}
						disabled={busy === c.id}
						onclick={() => act(c.id, 'decline')}
					>
						Decline
					</button>
				</div>
			</li>
		{/each}
	</ul>
{/if}

{#if rest.length}
	<ul>
		{#each rest.slice(0, shown) as c (c.id)}
			<li class="row" class:unread={c.unread}>
				<GroupBadge names={c.others} size={56} />
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- an app path with a server id -->
				<a class="text" href="/chat/{encodeURIComponent(c.id)}">
					<strong><bdi>{listTitle(c)}</bdi></strong>
					<span class="preview">
						{#if c.closed === 'evicted'}{WORDS.closedEvicted}
						{:else if c.closed === 'left'}{WORDS.closedLeft}
						{:else if c.closed === 'declined'}{WORDS.closedDeclined}
						{:else if c.warning}Needs your attention
						{:else}{c.preview}{/if}
					</span>
				</a>
				<span class="dot" class:on={c.unread} aria-hidden="true"></span>
				{#if c.unread}<span class="visually-hidden">Unread</span>{/if}
			</li>
		{/each}
	</ul>
	{#if rest.length > shown}
		<button class="more" type="button" onclick={() => (shown += PAGE)}>Show more</button>
	{/if}
{/if}

<style>
	.compose {
		position: relative;
	}
	.starts {
		position: absolute;
		inset-inline-end: 0;
		inset-block-start: calc(100% + var(--space-1));
		z-index: 6;
		inline-size: 200px;
		margin: 0;
		padding: var(--space-2);
		list-style: none;
		border: 1px solid var(--hairline);
		border-radius: var(--radius);
		background: var(--surface);
		box-shadow: 0 4px 24px rgb(0 0 0 / 0.18);
	}
	.compose .bar-button {
		padding: 0;
		background: none;
	}
	.starts[hidden] {
		display: none;
	}
	h2 {
		margin: var(--space-4) var(--gutter) var(--space-1);
		font-size: var(--text-base);
		font-weight: 700;
	}
	.problem {
		margin: 0;
		padding: 0 var(--gutter);
		min-block-size: 1.5em;
		color: var(--accent);
		overflow-wrap: anywhere;
	}
	.empty {
		padding: var(--space-5) var(--gutter);
		color: var(--text-muted);
		text-align: center;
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
		min-block-size: 72px;
		padding: var(--space-2) var(--gutter);
	}
	.text {
		display: flex;
		flex-direction: column;
		flex: 1;
		min-inline-size: 0;
		min-block-size: var(--touch);
		justify-content: center;
		color: var(--text);
		text-decoration: none;
	}
	strong,
	.preview {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	strong {
		font-weight: 400;
	}
	.row.unread strong {
		font-weight: 700;
	}
	.preview {
		color: var(--text-muted);
		font-size: var(--text-chrome);
	}
	.row.unread .preview {
		color: var(--text);
		font-weight: 600;
	}
	.dot {
		flex: none;
		inline-size: 10px;
		block-size: 10px;
		border-radius: 50%;
		background: transparent;
	}
	.dot.on {
		background: var(--accent);
	}
	.request {
		flex-wrap: wrap;
	}
	.buttons {
		display: flex;
		gap: var(--space-2);
	}
	button,
	.new {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-3);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-size: var(--text-chrome);
		font-weight: 600;
		text-decoration: none;
		cursor: pointer;
	}
	.starts .new {
		justify-content: flex-start;
		inline-size: 100%;
		padding: 0 var(--space-3);
		background: none;
		color: var(--text);
		font-size: var(--text-base);
		font-weight: 500;
	}
	.request button:first-child {
		background: var(--accent);
		color: var(--on-accent);
	}
	button:disabled {
		opacity: 0.6;
	}
	.more {
		display: flex;
		margin: var(--space-3) auto;
	}
</style>
