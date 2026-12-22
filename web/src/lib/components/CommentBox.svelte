<script lang="ts">
	import type { CommentView } from '#lib/api/types.ts';
	import {
		COMMENT_TOO_LONG,
		addComment,
		commentMessage,
		commentTooLong
	} from '#lib/events/comments.ts';

	// Writes a comment (events/comments.ts). The box sits in the page, not in a fixed bar, so the
	// shell keeps it and its Post button above the on screen keyboard (reveal.ts). Post stays
	// disabled while the box holds only white space, or more than 2,200 characters, which it says.
	// A comment the server refused stays in the box with the reason; a posted one empties it and
	// is handed to onposted. The text is 16 px, so iOS does not zoom the page on focus.
	type Props = { postId: string; requestId?: string; onposted: (c: CommentView) => void };

	let { postId, requestId, onposted }: Props = $props();

	let body = $state('');
	let busy = $state(false);
	let error = $state('');
	let said = $state('');

	const tooLong = $derived(commentTooLong(body));
	const blank = $derived(body.trim() === '');

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		if (busy || blank || tooLong) return;
		busy = true;
		error = '';
		said = '';
		try {
			const comment = await addComment(postId, body, requestId);
			body = '';
			said = 'Your comment was posted.';
			onposted(comment);
		} catch (failure) {
			error = commentMessage('add', failure);
		} finally {
			busy = false;
		}
	}

	const uid = $props.id();
</script>

<form class="box" onsubmit={submit}>
	<label class="visually-hidden" for="{uid}-body">Add a comment</label>
	<textarea
		id="{uid}-body"
		bind:value={body}
		rows="2"
		placeholder="Add a comment"
		inputmode="text"
		autocomplete="off"
		autocapitalize="sentences"
		enterkeyhint="enter"
		spellcheck="true"
		dir="auto"
		aria-invalid={tooLong ? 'true' : undefined}
		aria-describedby={tooLong || error ? `${uid}-error` : undefined}></textarea>
	<button type="submit" disabled={blank || tooLong} aria-busy={busy ? 'true' : undefined}>
		Post
	</button>
	{#if tooLong || error}
		<p class="error" id="{uid}-error" role="alert">{tooLong ? COMMENT_TOO_LONG : error}</p>
	{/if}
	<p class="visually-hidden" role="status">{said}</p>
</form>

<style>
	/* A borderless field and a text button: the form is one hairline row, sticky at the foot of the
	   comments, and Post is the accent word that lights once there is text. */
	.box {
		position: sticky;
		inset-block-end: var(--bar-stuck);
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
		margin-block-start: var(--space-2);
		padding-block: var(--space-1);
		border-block-start: 1px solid var(--hairline);
		background: var(--bg);
	}
	/* In the pane's foot the hairline over the box is the foot's own, and the box is 52 px. */
	:global(.foot) .box {
		position: static;
		min-block-size: 52px;
		margin: 0;
		padding-inline: var(--space-4) var(--space-2);
		border: 0;
		border-block-start: 1px solid var(--hairline);
		flex-wrap: nowrap;
	}
	:global(.foot) .box textarea {
		flex-basis: 0;
	}
	textarea {
		flex: 1 1 12rem;
		min-inline-size: 0;
		min-block-size: var(--touch);
		max-block-size: 10rem;
		padding: 10px 0;
		border: 0;
		border-radius: 0;
		background: transparent;
		color: var(--text);
		font: inherit;
		font-size: 1rem;
		line-height: 1.4;
		resize: none;
		field-sizing: content;
	}
	textarea::placeholder {
		color: var(--text-muted);
	}
	button {
		flex: none;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-2);
		border: 0;
		background: none;
		color: var(--accent);
		font: inherit;
		font-weight: 700;
		cursor: pointer;
	}
	button:disabled {
		color: var(--text-muted);
		opacity: 0.6;
		cursor: default;
	}
	.error {
		flex-basis: 100%;
		margin: 0;
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
</style>
