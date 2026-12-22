<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { ActionGuard } from '#lib/safety/guard.ts';
	import {
		ageWords,
		deleteNote,
		likeNote,
		noteFailure,
		noteLikers,
		setReplyQuote,
		unlikeNote,
		type Note,
		type NoteLikers
	} from '#lib/notes/notes.ts';
	import Avatar from './Avatar.svelte';
	import NavIcon from './NavIcon.svelte';
	import ReportButton from './ReportButton.svelte';

	// One note in a sheet (a modal dialog: the browser traps focus, closes it on Escape and gives
	// focus back). Another person's note shows its full text, its age, Like and Reply, and the
	// report control. The reader's own shows who liked it, Delete and "Leave a new note". Nobody
	// but the author sees a like count or a list of likers. Every failure is a sentence in the
	// sheet and changes nothing else.
	type Props = {
		note: Note;
		chat: boolean;
		// False where this browser is not a chat device: a reply cannot open a chat there.
		device?: boolean;
		onclose: () => void;
		onchanged: () => void;
		oncompose: () => void;
	};

	let { note, chat, device = true, onclose, onchanged, oncompose }: Props = $props();

	let dialog: HTMLDialogElement | undefined = $state();
	let liked = $state(untrack(() => note.liked));
	let busy = $state(false);
	let error = $state('');
	let likers: NoteLikers | null = $state.raw(null);
	let likersFailed = $state('');
	const guard = new ActionGuard();
	const uid = $props.id();

	onMount(() => {
		dialog?.showModal();
		if (note.mine) void readLikers();
	});

	async function readLikers(): Promise<void> {
		try {
			likers = await noteLikers();
			likersFailed = '';
		} catch (e) {
			likersFailed = noteFailure(e);
		}
	}

	async function toggleLike(): Promise<void> {
		if (!guard.begin()) return;
		busy = true;
		error = '';
		try {
			if (liked) await unlikeNote(note.id);
			else await likeNote(note.id);
			liked = !liked;
		} catch (e) {
			error = noteFailure(e);
			if (e instanceof Error && 'status' in e && e.status === 404) onchanged();
		} finally {
			guard.end();
			busy = false;
		}
	}

	async function remove(): Promise<void> {
		if (!guard.begin()) return;
		busy = true;
		error = '';
		try {
			await deleteNote();
			onchanged();
			dialog?.close();
		} catch (e) {
			error = noteFailure(e);
		} finally {
			guard.end();
			busy = false;
		}
	}

	function replace(): void {
		oncompose();
		dialog?.close();
	}

	// Replying opens the conversation with the author, the composer focused, with a quoted line of
	// the note above the first message. The quote is kept in memory for that one screen.
	async function reply(): Promise<void> {
		setReplyQuote(note.author.id, note.text);
		dialog?.close();
		const to = encodeURIComponent(note.author.username);
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- resolved just above, with a query that only this page reads
		await goto(`${resolve('/(app)/chat/new')}?to=${to}&go=1`);
	}
</script>

<dialog class="sheet" aria-labelledby="{uid}-title" bind:this={dialog} onclose={() => onclose()}>
	<div class="who">
		<Avatar user={note.author} size={64} />
		<h2 id="{uid}-title">
			{#if note.mine}Your note{:else}<bdi>
					{note.author.display_name || note.author.username}
				</bdi>{/if}
		</h2>
		<span class="age">{ageWords(note.created_at)}</span>
	</div>
	<p class="text" class:mine={note.mine} dir="auto">{note.text}</p>
	<div class="alert" role="alert">
		{#if error}<p>{error}</p>{/if}
	</div>

	{#if note.mine}
		<section aria-labelledby="{uid}-likes">
			<h3 id="{uid}-likes">Likes</h3>
			{#if likersFailed}
				<p class="hint">{likersFailed}</p>
				<button type="button" class="plain" onclick={() => void readLikers()}>Try again</button>
			{:else if !likers}
				<p class="hint" role="status">Loading likes</p>
			{:else if likers.count === 0}
				<p class="hint">No one has liked this note yet.</p>
			{:else}
				<p class="hint">{likers.count === 1 ? '1 like' : `${likers.count} likes`}</p>
				<ul class="likers">
					{#each likers.items as person (person.id)}
						<li><Avatar user={person} size={32} /><bdi>{person.username}</bdi></li>
					{/each}
				</ul>
			{/if}
		</section>
		<div class="acts">
			<button type="button" class="plain danger" disabled={busy} onclick={remove}>Delete</button>
			<button type="button" class="primary" disabled={busy} onclick={replace}>
				Leave a new note
			</button>
		</div>
	{:else}
		<div class="acts">
			<button
				type="button"
				class="like"
				class:on={liked}
				aria-pressed={liked}
				disabled={busy}
				onclick={toggleLike}
			>
				<NavIcon name="heart" size={20} filled={liked} />
				{liked ? 'Unlike' : 'Like'}
			</button>
			{#if chat && device}
				<button type="button" class="primary" onclick={reply}>Reply</button>
			{/if}
		</div>
		{#if chat && !device}
			<p class="hint">
				Replying needs this browser set up for chats.
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed app path -->
				<a class="plain" href="/settings/devices">Device settings</a>
			</p>
		{/if}
		<div class="more">
			<ReportButton
				target={{ type: 'note', id: note.id }}
				noun="note"
				name="Report this note"
				label="Report"
			/>
		</div>
	{/if}
	<div class="acts close">
		<button type="button" class="plain" onclick={() => dialog?.close()}>Close</button>
	</div>
</dialog>

<style>
	.sheet {
		inline-size: min(100% - 2 * var(--gutter), 26rem);
		max-block-size: calc(100dvh - 2 * var(--space-4));
		margin: max(var(--space-4), env(safe-area-inset-top)) auto auto;
		padding: var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
		color: var(--text);
		box-shadow: 0 8px 32px rgb(0 0 0 / 0.28);
		overflow-y: auto;
		overscroll-behavior: contain;
	}
	.sheet::backdrop {
		background: var(--scrim);
	}
	h2 {
		margin: 0;
		font-size: var(--text-base);
		font-weight: 600;
	}
	h3 {
		margin: var(--space-3) 0 var(--space-1);
		font-size: var(--text-base);
	}
	.who {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-1);
		margin-block-end: var(--space-3);
	}
	.age,
	.hint {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	/* The note in its bubble, the viewer's own in the colour of their own chat bubbles. */
	.text {
		position: relative;
		margin: 0 0 var(--space-4);
		padding: var(--space-3) var(--space-4);
		border-radius: 18px;
		background: var(--placeholder);
		font-size: var(--text-lg);
		line-height: 1.35;
		text-align: center;
		overflow-wrap: anywhere;
		overflow: hidden;
	}
	.text.mine {
		background: var(--bubble-own);
		color: var(--on-bubble-own);
	}
	.hint {
		margin: 0 0 var(--space-2);
	}
	.hint a {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
	}
	.alert:empty {
		display: none;
	}
	.alert p {
		margin: 0 0 var(--space-3);
		padding: var(--space-3);
		border: 1px solid var(--accent);
		border-radius: var(--radius-sm);
	}
	.likers {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		max-block-size: 10rem;
		margin: 0 0 var(--space-3);
		padding: 0;
		overflow-y: auto;
		list-style: none;
	}
	.likers li {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: 44px;
	}
	.acts {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
		justify-content: flex-end;
		margin-block-start: var(--space-3);
	}
	.close {
		margin-block-start: var(--space-2);
	}
	.more {
		display: flex;
		justify-content: flex-start;
		margin-block-start: var(--space-2);
	}
	button {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: var(--space-2);
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button.primary {
		background: var(--accent);
		color: var(--on-accent);
	}
	button.like.on {
		color: var(--like);
	}
	button.plain {
		background: transparent;
	}
	button.danger {
		color: var(--accent);
	}
	button:disabled {
		opacity: 0.6;
		cursor: default;
	}
	button:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	@media (prefers-reduced-motion: no-preference) {
		button {
			transition: transform var(--dur-press) var(--ease);
		}
		button:active:not(:disabled) {
			transform: scale(0.96);
		}
	}
</style>
