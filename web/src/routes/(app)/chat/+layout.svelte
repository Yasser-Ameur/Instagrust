<script lang="ts">
	import { onDestroy, onMount, type Snippet } from 'svelte';
	import { page } from '$app/state';
	import InstantsEntry from '#lib/components/InstantsEntry.svelte';
	import { GENERIC } from '#lib/auth/errors.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import { chatState, syncChat } from '#lib/chat/controller.svelte.ts';
	import { keyWarning } from '#lib/chat/own_key.svelte.ts';
	import { WORDS } from '#lib/chat/words.ts';
	import NoteTray from '#lib/components/NoteTray.svelte';
	import { setMediaPrefix } from '#lib/media_prefix.ts';
	import { keptMeta, loadMeta } from '#lib/meta.ts';
	import Inbox from './Inbox.svelte';

	// The chat screens share one open chat (the store, the socket, the sync). It opens when the
	// first chat screen does, the wasm module loading only when a screen needs it, and it closes,
	// store and socket with it, when the last one goes or the user changes or signs out.
	let { children }: { children: Snippet } = $props();

	const userId = $derived(me.value?.user.id ?? null);
	// Read live at each add: the own key warning blocks adding anyone while it is set.
	const ownKey = () => keyWarning(me.value?.user.id ?? null);

	// Where the server does not serve chat nothing opens: no store, no module, no socket, and the
	// screens say so in one plain sentence. Until GET /meta answers the chat waits; a server that
	// cannot be reached is treated as one that serves chat, so the screens keep their own errors.
	let served: boolean | null = $state(keptMeta()?.chat_enabled ?? null);
	$effect(() => {
		// The same answer says where the sealed attachments are fetched from.
		void loadMeta().then((m) => {
			if (m) setMediaPrefix(m.public_media_prefix);
			served = m ? m.chat_enabled : true;
		});
	});

	// The notes tray does not wait for the chat: on the inbox, where the chat is not open the
	// tray stands above the sentence that says why, and where it is open the page holds it.
	const onInbox = $derived(page.url.pathname.replace(/\/+$/, '') === '/chat');
	const chatClosed = $derived(
		served === false || chatState.status === 'no_device' || chatState.status === 'failed'
	);

	$effect(() => {
		if (served === true) void syncChat(userId, ownKey);
	});
	onDestroy(() => {
		void syncChat(null);
	});

	// From 1024 px the inbox is the start pane and the open thread (or the empty pane) fills the
	// rest; on a phone one of the two shows. The breakpoint is the one of the styles below.
	const WIDE = '(min-width: 1024px)';
	let wide = $state(typeof matchMedia === 'function' && matchMedia(WIDE).matches);
	onMount(() => {
		const query = matchMedia(WIDE);
		const read = () => (wide = query.matches);
		query.addEventListener('change', read);
		read();
		return () => query.removeEventListener('change', read);
	});
	const atInbox = $derived(page.route?.id === '/(app)/chat');
	const inboxReady = $derived(
		served !== false && chatState.status === 'ready' && chatState.userId === userId
	);
</script>

{#if onInbox && chatClosed}
	<NoteTray />
{/if}
<!-- The way into Instants is the first row of the inbox. While the inbox is not there (no chat device,
     chat off, chat opening or failed) the layout draws it alone, because Instants do not use chat. -->
{#if atInbox && !inboxReady}<InstantsEntry />{/if}

{#if served === false}
	<p class="note" role="status">{WORDS.chatOff}</p>
{:else if chatState.status === 'ready' && chatState.userId === userId}
	<div class="split split-page" class:at-inbox={atInbox}>
		{#if wide || atInbox}
			<section class="inbox" aria-label="Conversations">
				<Inbox heading={atInbox} />
			</section>
		{/if}
		<div class="detail">{@render children()}</div>
	</div>
{:else if chatState.status === 'no_device' || chatState.status === 'failed'}
	<section class="note" role="alert">
		<p>{chatState.message || GENERIC}</p>
		{#if chatState.status === 'no_device'}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed app path -->
			<a href="/settings/devices">Device settings</a>
		{:else}
			<button
				type="button"
				onclick={() => void syncChat(null).then(() => syncChat(userId, ownKey))}
			>
				Try again
			</button>
		{/if}
	</section>
{:else}
	<p class="note" role="status">Opening your chats</p>
{/if}

<style>
	/* A phone: the inbox, or the screen that came from it. */
	.at-inbox .detail {
		display: none;
	}
	/* A thread that is short still keeps its composer at the foot of the screen: the list takes the
	   room the page leaves. */
	.detail {
		display: flex;
		flex-direction: column;
		min-block-size: 100dvh;
	}
	.detail :global(.log) {
		flex: 1 1 auto;
	}
	@media (min-width: 1024px) {
		.split {
			display: grid;
			grid-template-columns: minmax(350px, 400px) minmax(0, 1fr);
			align-items: start;
		}
		.at-inbox .detail {
			display: flex;
		}
		/* The inbox is beside the thread, so the thread has no way back to draw. */
		.detail :global(.chat-head .back) {
			display: none;
		}
		.detail :global(.chat-head) {
			padding-inline-start: var(--space-3);
		}
		/* The inbox stays on screen while the thread beside it scrolls with the page. */
		.inbox {
			position: sticky;
			inset-block-start: 0;
			block-size: 100dvh;
			overflow-y: auto;
			overscroll-behavior: contain;
			border-inline-end: 1px solid var(--hairline);
		}
		.detail {
			min-inline-size: 0;
		}
	}
	.note {
		margin: 0;
		padding: var(--space-5) var(--gutter);
		min-block-size: 8rem;
		overflow-wrap: anywhere;
	}
	.note p {
		margin: 0 0 var(--space-3);
	}
	a,
	button {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		text-decoration: none;
		cursor: pointer;
	}
</style>
