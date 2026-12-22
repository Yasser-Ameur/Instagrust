<script lang="ts">
	import { onDestroy, onMount, type Component } from 'svelte';
	import { me } from '#lib/auth/session.svelte.ts';
	import { chatState } from '#lib/chat/controller.svelte.ts';
	import { keptMeta } from '#lib/meta.ts';
	import { listNotes, noteFailure, othersShown, type Note } from '#lib/notes/notes.ts';
	import Avatar from './Avatar.svelte';

	// The notes tray at the top of the chat list (DESIGN 4.3.12: GET /notes): the reader's own tile
	// first, "Your note" with a plus while there is none, then the notes of their mutual followers,
	// newest first, each a small speech bubble above a round picture with the name under it. A tap
	// opens a sheet. The tray reads again when it opens and when the window comes back into focus, and
	// shows no one else's note to someone who chose to hide notes, and keeps their own tile. The row keeps one height from its first
	// paint whatever it holds, and scrolls sideways inside itself.
	const REFRESH_MS = 30_000;
	// The round picture of each tile, as the stories row draws its own.
	const AVATAR = 60;

	let own: Note | null = $state.raw(null);
	let items: Note[] = $state.raw([]);
	let phase = $state<'loading' | 'ready' | 'failed'>('loading');
	let failure = $state('');
	let sheet = $state<'none' | 'view' | 'compose'>('none');
	let opened: Note | null = $state.raw(null);
	let controller: AbortController | null = null;
	let loadedAt = 0;
	let View: Component<{
		note: Note;
		chat: boolean;
		device: boolean;
		onclose: () => void;
		onchanged: () => void;
		oncompose: () => void;
	}> | null = $state(null);
	let Compose: Component<{ onclose: () => void; onchanged: () => void }> | null = $state(null);
	let loadFailed = $state(false);
	let lastTile: HTMLElement | null = null;

	const hidden = $derived(me.value?.settings.hide_notes === true);
	// Reply goes to the chat; where the server serves none the action is not offered.
	const chat = $derived(keptMeta()?.chat_enabled !== false);
	// Replying needs this browser to be a chat device.
	const device = $derived(chatState.status !== 'no_device');
	const shown = $derived(othersShown(items, hidden));

	async function load(): Promise<void> {
		controller?.abort();
		const c = (controller = new AbortController());
		if (phase !== 'ready') phase = 'loading';
		try {
			const list = await listNotes(c.signal);
			own = list.own;
			items = list.items;
			phase = 'ready';
			loadedAt = Date.now();
		} catch (e) {
			if (c.signal.aborted) return;
			failure = noteFailure(e);
			phase = 'failed';
		}
	}

	function refresh(): void {
		if (Date.now() - loadedAt < REFRESH_MS) return;
		void load();
	}

	function onVisible(): void {
		if (document.visibilityState === 'visible') refresh();
	}

	onMount(() => {
		void load();
		window.addEventListener('focus', refresh);
		document.addEventListener('visibilitychange', onVisible);
	});
	onDestroy(() => {
		controller?.abort();
		if (typeof window !== 'undefined') window.removeEventListener('focus', refresh);
		if (typeof document !== 'undefined')
			document.removeEventListener('visibilitychange', onVisible);
	});

	async function open(note: Note | null, event: Event): Promise<void> {
		lastTile = event.currentTarget as HTMLElement;
		loadFailed = false;
		try {
			if (note) {
				View ??= (await import('./NoteSheet.svelte')).default;
				opened = note;
				sheet = 'view';
			} else {
				Compose ??= (await import('./NoteCompose.svelte')).default;
				sheet = 'compose';
			}
		} catch {
			loadFailed = true;
		}
	}

	async function compose(): Promise<void> {
		try {
			Compose ??= (await import('./NoteCompose.svelte')).default;
			sheet = 'compose';
		} catch {
			loadFailed = true;
		}
	}

	function closed(): void {
		sheet = 'none';
		opened = null;
		lastTile?.focus({ preventScroll: true });
	}

	function changed(): void {
		void load();
	}
</script>

<section class="tray" aria-labelledby="notes-title">
	<h2 id="notes-title" class="visually-hidden">Notes</h2>
	<ul>
		<li>
			<button
				type="button"
				class="tile"
				aria-haspopup="dialog"
				aria-label={own ? `Your note: ${own.text}` : 'Your note. Leave a note'}
				onclick={(e) => open(own, e)}
			>
				<span class="bubble mine" class:empty={!own} aria-hidden="true" dir="auto">
					<span class="clip">{own ? own.text : 'Add a note'}</span>
				</span>
				<span class="face">
					{#if me.value}<Avatar user={me.value.user} size={AVATAR} />{/if}
					{#if !own}
						<span class="plus" aria-hidden="true">
							<svg viewBox="0 0 24 24"><path d="M12 7v10M7 12h10" /></svg>
						</span>
					{/if}
				</span>
				<span class="name">Your note</span>
			</button>
		</li>
		{#each shown as note (note.id)}
			<li>
				<button
					type="button"
					class="tile"
					aria-haspopup="dialog"
					aria-label={`${note.author.username}: ${note.text}`}
					onclick={(e) => open(note, e)}
				>
					<span class="bubble" aria-hidden="true" dir="auto">
						<span class="clip">{note.text}</span>
					</span>
					<span class="face"><Avatar user={note.author} size={AVATAR} /></span>
					<span class="name"><bdi>{note.author.username}</bdi></span>
				</button>
			</li>
		{/each}
		{#if phase === 'loading'}
			<li class="status"><p role="status" class="visually-hidden">Loading notes</p></li>
			{#each [0, 1, 2] as n (n)}
				<li class="ghost" aria-hidden="true">
					<span class="skeleton bubble-ghost"></span>
					<span class="skeleton face-ghost"></span>
				</li>
			{/each}
		{:else if phase === 'failed'}
			<li class="status" role="alert">
				<p>{failure} Notes could not be loaded.</p>
				<button type="button" class="again" onclick={() => void load()}>Try again</button>
			</li>
		{:else if !hidden && items.length === 0}
			<li class="status"><p>No notes from your mutual followers.</p></li>
		{/if}
	</ul>
	{#if loadFailed}
		<p class="problem" role="alert">The note could not be opened. Try again.</p>
	{/if}
</section>
{#if sheet === 'view' && View && opened}
	<View note={opened} {chat} {device} onclose={closed} onchanged={changed} oncompose={compose} />
{:else if sheet === 'compose' && Compose}
	<Compose onclose={closed} onchanged={changed} />
{/if}

<style>
	.tray {
		contain: inline-size;
		min-inline-size: 0;
		border-block-end: 1px solid var(--hairline);
	}
	/* One height from the first paint: a bubble of two lines, the picture and the name. The row
	   scrolls sideways inside itself and fades at its edges to say it goes on. */
	ul {
		position: relative;
		display: flex;
		align-items: flex-start;
		gap: var(--space-1);
		min-block-size: 140px;
		margin: 0;
		padding: var(--space-3) var(--gutter);
		overflow-x: auto;
		overscroll-behavior-x: contain;
		scroll-snap-type: x proximity;
		scroll-padding-inline: var(--gutter);
		list-style: none;
		scrollbar-width: none;
		mask-image: linear-gradient(
			to right,
			transparent 0,
			#000 var(--gutter),
			#000 calc(100% - 24px),
			transparent 100%
		);
	}
	ul::-webkit-scrollbar {
		display: none;
	}
	li {
		flex: none;
		scroll-snap-align: start;
	}
	.tile {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		inline-size: 80px;
		min-block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--text);
		font: inherit;
		cursor: pointer;
	}
	/* The note in a small rounded bubble above the picture, with a short tail towards it. */
	.bubble {
		position: relative;
		display: flex;
		align-items: center;
		justify-content: center;
		inline-size: 100%;
		block-size: 46px;
		padding: 0 var(--space-2);
		border-radius: 18px;
		background: var(--placeholder);
		color: var(--text);
		font-size: var(--text-meta);
		line-height: 1.25;
		text-align: center;
		overflow-wrap: anywhere;
	}
	.bubble::after {
		content: '';
		position: absolute;
		inset-block-end: -4px;
		inset-inline-start: calc(50% - 5px);
		inline-size: 10px;
		block-size: 10px;
		border-radius: 2px;
		background: inherit;
		transform: rotate(45deg);
	}
	/* The reader's own note takes the colour of their own chat bubbles. */
	.bubble.mine:not(.empty) {
		background: var(--bubble-own);
		color: var(--on-bubble-own);
	}
	.bubble.empty {
		color: var(--text-muted);
	}
	.clip {
		display: -webkit-box;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		overflow: hidden;
	}
	.face {
		position: relative;
		display: grid;
	}
	.plus {
		position: absolute;
		inset-block-end: 0;
		inset-inline-end: 0;
		display: grid;
		place-items: center;
		inline-size: 22px;
		block-size: 22px;
		border-radius: 50%;
		background: var(--accent);
		color: var(--on-accent);
		box-shadow: 0 0 0 2px var(--bg);
	}
	.plus svg {
		inline-size: 14px;
		block-size: 14px;
		fill: none;
		stroke: currentColor;
		stroke-width: 2.5;
		stroke-linecap: round;
	}
	.name {
		max-inline-size: 100%;
		overflow: hidden;
		font-size: var(--text-meta);
		line-height: 1.3;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.ghost {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		inline-size: 80px;
	}
	.bubble-ghost {
		inline-size: 100%;
		block-size: 46px;
		border-radius: 18px;
	}
	.face-ghost {
		inline-size: 60px;
		block-size: 60px;
		border-radius: 50%;
	}
	.status {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: 64px;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.status p {
		margin: 0;
	}
	.again {
		inline-size: auto;
		min-inline-size: var(--touch);
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	.problem {
		margin: 0;
		padding: 0 var(--gutter) var(--space-2);
		color: var(--accent);
		font-size: var(--text-sm);
	}
	.tile:focus-visible,
	.again:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	@media (prefers-reduced-motion: no-preference) {
		.tile {
			transition: transform var(--dur-press) var(--ease);
		}
		.tile:active {
			transform: scale(0.96);
		}
	}
</style>
