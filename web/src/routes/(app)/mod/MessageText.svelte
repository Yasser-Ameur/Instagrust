<script lang="ts">
	import type { ReportedMessage } from '#lib/mod/api.ts';
	import { MOD_TEXT } from '#lib/mod/sentences.ts';
	import Inert from './Inert.svelte';

	// The text of a reported message. The person who reported wrote it, and the server cannot check
	// that it is what the message said, so the label stays beside it whenever the server does not say
	// it was verified (today it never does). The text is inert, like every other text here.
	let { message }: { message: ReportedMessage } = $props();
	const unverified = $derived(message.plaintext_verified !== true);
</script>

<figure class="message">
	{#if unverified}
		<figcaption class="unverified">
			<strong>{MOD_TEXT.unverified}</strong>
			<span>{MOD_TEXT.unverifiedWhy}</span>
		</figcaption>
	{:else}
		<figcaption class="verified"><strong>{MOD_TEXT.verified}</strong></figcaption>
	{/if}
	<blockquote>
		{#if message.plaintext === ''}{MOD_TEXT.noText}{:else}<Inert text={message.plaintext} />{/if}
	</blockquote>
	<p class="meta">
		{MOD_TEXT.messageIn}: <bdi>{message.conversation_id}</bdi>, <bdi>{message.seq}</bdi>.
		{message.ciphertext_retained ? MOD_TEXT.kept : MOD_TEXT.notKept}
	</p>
</figure>

<style>
	.message {
		margin: 0 0 var(--space-3);
	}
	figcaption {
		position: sticky;
		inset-block-start: var(--header-stuck);
		z-index: 1;
		background: var(--surface);
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		margin-block-end: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--accent);
		border-radius: var(--radius-sm);
		font-size: var(--text-sm);
	}
	.verified {
		border-color: var(--border);
	}
	blockquote {
		margin: 0 0 var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-inline-start: 3px solid var(--border);
	}
	.meta {
		margin: 0;
		color: var(--text-muted);
		font-size: var(--text-sm);
		overflow-wrap: anywhere;
	}
</style>
