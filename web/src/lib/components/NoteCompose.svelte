<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { armUnlock } from '#lib/auth/errors.ts';
	import { ApiFailure } from '#lib/api/client.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import Avatar from './Avatar.svelte';
	import {
		NOTE_MAX,
		NOTE_NOTICE,
		noteFailure,
		noteLength,
		noteProblem,
		noteText,
		putNote
	} from '#lib/notes/notes.ts';

	// The sheet that makes a note: one line of at most 60 characters as a person counts them, a
	// live counter, and one plain sentence about what a note is. Sharing replaces the note the
	// account has. A refusal changes the sentence and never the typed text; after a 429 the share
	// button waits out the time the server asked for.
	type Props = { onclose: () => void; onchanged: () => void };
	let { onclose, onchanged }: Props = $props();

	let dialog: HTMLDialogElement | undefined = $state();
	let field: HTMLTextAreaElement | undefined = $state();
	let typed = $state('');
	let sending = $state(false);
	let error = $state('');
	let held = $state(false);
	let cancelHold = () => {};
	const uid = $props.id();

	const count = $derived(noteLength(typed));
	const problem = $derived(typed === '' ? null : noteProblem(typed));
	const ready = $derived(typed.trim() !== '' && noteProblem(typed) === null);

	onMount(() => {
		dialog?.showModal();
		field?.focus();
	});
	onDestroy(() => cancelHold());

	async function share(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!ready || sending || held) return;
		sending = true;
		error = '';
		try {
			await putNote(noteText(typed));
			onchanged();
			dialog?.close();
		} catch (e) {
			error = noteFailure(e, 'share');
			if (e instanceof ApiFailure && e.code === 'rate_limited') {
				held = true;
				cancelHold();
				const wait = e.retryAfter && e.retryAfter > 0 ? e.retryAfter : 10;
				cancelHold = armUnlock(wait * 1000, () => (held = false));
			}
		} finally {
			sending = false;
		}
	}

	// A note is one line: Enter shares it and never adds a line break.
	function onkey(event: KeyboardEvent): void {
		if (event.key === 'Enter') {
			event.preventDefault();
			(event.currentTarget as HTMLElement).closest('form')?.requestSubmit();
		}
	}
</script>

<dialog class="sheet" aria-labelledby="{uid}-title" bind:this={dialog} onclose={() => onclose()}>
	<h2 id="{uid}-title">Leave a note</h2>
	<div class="preview" aria-hidden="true">
		<span class="bubble" class:empty={typed.trim() === ''} dir="auto">
			<span class="clip">{typed.trim() === '' ? 'Your note' : typed}</span>
		</span>
		{#if me.value}<Avatar user={me.value.user} size={60} />{/if}
	</div>
	<p class="hint">{NOTE_NOTICE}</p>
	<div class="alert" role="alert">
		{#if error}<p>{error}</p>{/if}
	</div>
	<form novalidate onsubmit={share}>
		<label class="visually-hidden" for="{uid}-text">Your note</label>
		<textarea
			id="{uid}-text"
			rows="2"
			dir="auto"
			autocapitalize="sentences"
			enterkeyhint="send"
			aria-invalid={problem ? 'true' : undefined}
			aria-describedby="{uid}-count{problem ? ` ${uid}-problem` : ''}"
			bind:this={field}
			bind:value={typed}
			onkeydown={onkey}></textarea>
		<p class="hint count" id="{uid}-count" aria-live="polite">
			<span class:over={count > NOTE_MAX}>{count} / {NOTE_MAX}</span>
		</p>
		{#if problem}<p class="problem" id="{uid}-problem">{problem}</p>{/if}
		<div class="acts">
			<button type="button" class="plain" onclick={() => dialog?.close()}>Cancel</button>
			<button type="submit" disabled={!ready || sending || held}>
				{sending ? 'Sharing' : 'Share'}
			</button>
		</div>
	</form>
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
		margin: 0 0 var(--space-3);
		font-size: var(--text-base);
		font-weight: 600;
		text-align: center;
	}
	p {
		margin: 0 0 var(--space-2);
		overflow-wrap: anywhere;
	}
	/* The note as the tray will draw it: the bubble over the round picture. */
	.preview {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		margin-block-end: var(--space-3);
	}
	.bubble {
		position: relative;
		display: flex;
		align-items: center;
		justify-content: center;
		max-inline-size: 100%;
		min-inline-size: 96px;
		min-block-size: 46px;
		padding: var(--space-2) var(--space-4);
		border-radius: 18px;
		background: var(--bubble-own);
		color: var(--on-bubble-own);
		line-height: 1.3;
		text-align: center;
		overflow-wrap: anywhere;
	}
	.bubble.empty {
		background: var(--placeholder);
		color: var(--text-muted);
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
	.clip {
		display: -webkit-box;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 3;
		line-clamp: 3;
		overflow: hidden;
	}
	.hint {
		color: var(--text-muted);
		font-size: var(--text-sm);
		text-align: center;
	}
	.count {
		text-align: end;
	}
	.over,
	.problem {
		color: var(--accent);
		font-weight: 600;
	}
	.problem {
		font-size: var(--text-sm);
	}
	.alert:empty {
		display: none;
	}
	.alert p {
		padding: var(--space-3);
		border: 1px solid var(--accent);
		border-radius: var(--radius-sm);
	}
	/* The one field style: soft filled, 16 px text, at least 44 px tall. */
	textarea {
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: var(--space-3);
		border: 1px solid transparent;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-size: 1rem;
		resize: none;
	}
	[aria-invalid='true'] {
		border-color: var(--accent);
	}
	.acts {
		display: flex;
		gap: var(--space-2);
		justify-content: flex-end;
		margin-block-start: var(--space-3);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--on-accent);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button.plain {
		background: transparent;
		color: var(--text);
	}
	button:disabled {
		opacity: 0.6;
		cursor: default;
	}
	button:focus-visible,
	textarea:focus-visible {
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
