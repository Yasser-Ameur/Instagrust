<script lang="ts">
	import { onDestroy } from 'svelte';
	import {
		ObjectUrl,
		isExpired,
		openAttachment,
		shownAs,
		type StreamModule
	} from '#lib/chat/attachments.ts';
	import type { LogEntry } from '#lib/chat/conversations.ts';
	import { ATTACH } from '#lib/chat/words.ts';

	// One attachment of a chat message. Nothing is fetched until the person taps: the ciphertext
	// is then loaded, checked against its SHA-256 and opened (attachments.ts), and only an opened
	// file is drawn. A file that fails its check is refused and never shown. A blob older than the server keeps it,
	// or one the server no longer has, says "Attachment expired". The object URL made for the file
	// is revoked when this bubble goes away.
	type Props = {
		entry: LogEntry;
		now?: () => number;
		// The module that opens a stream, given by the screen from the chat it belongs to.
		module?: () => Promise<StreamModule>;
	};
	let { entry, now = Date.now, module }: Props = $props();

	const ref = $derived(entry.attachment!);
	let phase = $state<'idle' | 'loading' | 'ready' | 'tampered' | 'failed' | 'expired'>('idle');
	let src = $state('');
	const urls = new ObjectUrl();
	let busy = false;

	const expired = $derived(phase === 'expired' || isExpired(entry.ts, now()));
	const as = $derived(shownAs(ref));
	const label = $derived(
		ref.name ??
			{ image: ATTACH.photo, video: ATTACH.video, voice: ATTACH.voice, file: ATTACH.file }[as]
	);
	const action = $derived(
		{
			image: ATTACH.openPhoto,
			video: ATTACH.openVideo,
			voice: ATTACH.openVoice,
			file: ATTACH.openFile
		}[as]
	);
	const size = $derived(
		ref.size < 1024
			? `${ref.size} B`
			: ref.size < 1024 * 1024
				? `${Math.round(ref.size / 1024)} KB`
				: `${(ref.size / (1024 * 1024)).toFixed(1)} MB`
	);

	async function open(): Promise<void> {
		if (busy || !module) return;
		busy = true;
		phase = 'loading';
		try {
			const out = await openAttachment(await module(), ref, { ts: entry.ts, now });
			if (out.state === 'ok') {
				src = urls.make(out.blob);
				phase = 'ready';
			} else phase = out.state;
		} catch {
			phase = 'failed';
		} finally {
			busy = false;
		}
	}

	onDestroy(() => urls.release());
</script>

<div class="att">
	{#if expired}
		<p class="note" role="status">{ATTACH.expired}</p>
	{:else if phase === 'tampered'}
		<p class="note bad" role="alert">{ATTACH.refused}</p>
	{:else if phase === 'ready'}
		{#if as === 'image'}
			<img {src} alt={label} />
		{:else if as === 'video'}
			<!-- svelte-ignore a11y_media_has_caption -->
			<video {src} controls preload="metadata" playsinline aria-label={label}></video>
		{:else if as === 'voice'}
			<audio {src} controls preload="metadata" aria-label={label}></audio>
		{:else}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- an object URL of the opened file, saved and not navigated to -->
			<a class="btn" href={src} download={ref.name ?? 'file'}>
				<span class="name" dir="auto">{ATTACH.save}</span>
			</a>
		{/if}
	{:else}
		<button type="button" class="btn" disabled={phase === 'loading'} onclick={open}>
			<span class="name" dir="auto">{phase === 'loading' ? ATTACH.opening : action}</span>
			<span class="meta" dir="auto">{as === 'voice' ? '' : `${label}, `}{size}</span>
		</button>
		{#if phase === 'failed'}
			<p class="note bad" role="alert">{ATTACH.loadFailed}</p>
		{/if}
	{/if}
</div>

<style>
	.att {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		min-inline-size: 0;
		overflow-wrap: anywhere;
	}
	img,
	video {
		display: block;
		max-inline-size: 100%;
		block-size: auto;
		max-block-size: 60dvh;
		border-radius: var(--radius-sm);
	}
	/* A fixed width the bubble's own width cannot make cyclic: a percentage here resolved to nothing
	   inside the shrink to fit bubble and the player showed no controls (a browser pass). */
	audio {
		display: block;
		inline-size: 16rem;
		max-inline-size: 100%;
		min-block-size: var(--touch);
	}
	.note {
		margin: 0;
		color: var(--text-muted);
		overflow-wrap: anywhere;
	}
	.bad {
		color: var(--accent);
	}
	.btn {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: var(--space-1) var(--space-3);
		border: 1px solid color-mix(in srgb, currentColor 30%, transparent);
		border-radius: var(--radius-sm);
		background: transparent;
		color: inherit;
		font: inherit;
		text-align: start;
		text-decoration: none;
		overflow-wrap: anywhere;
		touch-action: manipulation;
		cursor: pointer;
	}
	.btn:disabled {
		opacity: 0.6;
	}
	.btn:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	.name {
		font-weight: 600;
	}
	.meta {
		opacity: 0.75;
		font-size: var(--text-sm);
	}
</style>
