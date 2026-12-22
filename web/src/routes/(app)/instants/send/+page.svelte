<script lang="ts">
	import '#lib/auth/forms.css';
	import { onDestroy } from 'svelte';
	import { resolve } from '$app/paths';
	import { api } from '#lib/api/client.ts';
	import type { MediaView } from '#lib/api/types.ts';
	import { CameraError, takePhoto } from '#lib/capture/camera.ts';
	import { CameraSession } from '#lib/capture/camera_session.ts';
	import PageBar from '#lib/components/PageBar.svelte';
	import { captionLength, captionProblem, CAPTION_MAX_CHARS } from '#lib/instants/caption.ts';
	import { loadHidden, sendInstant } from '#lib/instants/client.ts';
	import { failureSentence } from '#lib/instants/failure.ts';
	import { cameraSentence } from '#lib/instants/camera_words.ts';
	import {
		CAMERA_ONLY,
		NOT_ENCRYPTED,
		SCREENSHOT,
		WORDS,
		waitPhrase
	} from '#lib/instants/words.ts';
	import { mediaFailureMessage, normalizeMessage, uploadMessage } from '#lib/media/messages.ts';
	import { NormalizeError, normalizePhoto } from '#lib/media/normalize.ts';
	import { UploadFailure, sleep, uploadFile } from '#lib/media/upload.ts';
	import { network } from '#lib/online.svelte.ts';

	// Sending an Instant: the camera, one photo taken now, an optional caption, Send. There is no
	// way to choose a file, no filter and no editing: an Instant is what the camera sees at the
	// moment of sending. The two honest sentences are on the screen before anything is sent.
	const WATCH_EVERY_MS = 1500;
	const WATCH_FOR_MS = 120_000;

	type Phase = 'idle' | 'opening' | 'live' | 'preview' | 'sending' | 'sent';
	let phase = $state<Phase>('idle');
	let alert = $state('');
	let status = $state('');
	let caption = $state('');
	let preview = $state('');
	let blob: Blob | null = null;
	let live: HTMLVideoElement | undefined = $state();
	let taking = $state(false);
	let gone = false;

	const session = new CameraSession({
		onEnded: () => {
			if (phase === 'live') {
				phase = 'idle';
				alert = cameraSentence('stopped');
			}
		}
	});
	const problem = $derived(captionProblem(caption));
	const count = $derived(captionLength(caption));

	$effect(() => {
		if (live && session.stream && phase === 'live') {
			live.srcObject = session.stream;
			void live.play().catch(() => {});
		}
	});

	async function start(): Promise<void> {
		alert = '';
		phase = 'opening';
		try {
			const stream = await session.open(false, 'user');
			phase = stream ? 'live' : 'idle';
		} catch (e) {
			phase = 'idle';
			alert = cameraSentence(e instanceof CameraError ? e.problem : 'failed');
		}
	}

	async function take(): Promise<void> {
		if (!live || taking) return;
		taking = true;
		alert = '';
		try {
			const file = await session.photo(() => takePhoto(live!));
			if (!file) return;
			const prepared = await normalizePhoto(file);
			session.close();
			blob = prepared;
			preview = URL.createObjectURL(prepared);
			phase = 'preview';
		} catch (e) {
			alert =
				e instanceof NormalizeError
					? normalizeMessage(e)
					: cameraSentence(e instanceof CameraError ? e.problem : 'failed');
		} finally {
			taking = false;
		}
	}

	function forget(): void {
		if (preview) URL.revokeObjectURL(preview);
		preview = '';
		blob = null;
	}

	async function again(): Promise<void> {
		forget();
		await start();
	}

	// Waits for the photo to finish processing: an Instant is made of a ready photo only.
	async function ready(id: string): Promise<void> {
		const until = Date.now() + WATCH_FOR_MS;
		while (!gone && Date.now() < until) {
			const m = await api<MediaView>('GET', `/media/${encodeURIComponent(id)}`);
			if (m.state === 'ready') return;
			if (m.state === 'failed')
				throw new Error(mediaFailureMessage(m.failure ?? 'internal', m.kind));
			await sleep(WATCH_EVERY_MS);
		}
		throw new Error(WORDS.processing);
	}

	async function send(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (phase !== 'preview' || !blob || problem) return;
		phase = 'sending';
		alert = '';
		status = WORDS.sending;
		try {
			// Ask first whether a send is allowed now, so a photo that cannot be sent is not uploaded.
			const allowed = await loadHidden();
			if (allowed.sends_left <= 0) {
				phase = 'preview';
				status = '';
				alert = WORDS.rateLimited(allowed.next_send_s ? waitPhrase(allowed.next_send_s) : null);
				return;
			}
			const result = await uploadFile(blob, 'instant_image', () => {});
			const media = result.media;
			if (!media) throw new Error(WORDS.loadFailed);
			if (media.state !== 'ready') {
				status = WORDS.processing;
				await ready(media.id);
			}
			await sendInstant(media.id, caption);
			forget();
			phase = 'sent';
			status = WORDS.sent;
		} catch (e) {
			phase = 'preview';
			status = '';
			alert =
				e instanceof UploadFailure
					? uploadMessage(e, null, new Date())
					: e instanceof Error && !('code' in e)
						? e.message
						: failureSentence(e);
		}
	}

	onDestroy(() => {
		gone = true;
		session.destroy();
		forget();
	});
</script>

<svelte:head><title>{WORDS.sendTitle} · {__PRODUCT_NAME__}</title></svelte:head>

<PageBar heading back={resolve('/(app)/instants')} title={WORDS.sendTitle} />

<form class="capture" onsubmit={send}>
	<p class="notice">{NOT_ENCRYPTED}</p>
	<p class="notice">{CAMERA_ONLY} {SCREENSHOT}</p>

	{#if !network.online}<p role="status">{WORDS.offline}</p>{/if}

	{#if phase === 'idle' || phase === 'opening'}
		<button type="button" disabled={phase === 'opening'} onclick={() => void start()}>
			{WORDS.camera}
		</button>
	{:else if phase === 'live'}
		<video bind:this={live} class="frame" playsinline muted aria-label="Camera"></video>
		<button type="button" disabled={taking} onclick={() => void take()}>{WORDS.take}</button>
	{:else if phase === 'preview' || phase === 'sending'}
		<img class="frame" src={preview} alt="Preview of your Instant" />
		<label for="instant-caption">{WORDS.caption}</label>
		<input
			id="instant-caption"
			type="text"
			dir="auto"
			autocomplete="off"
			bind:value={caption}
			aria-describedby="instant-count"
			disabled={phase === 'sending'}
		/>
		<p id="instant-count" class="count" class:over={captionLength(caption) > CAPTION_MAX_CHARS}>
			{WORDS.captionCount(count)}
		</p>
		{#if problem}<p role="alert" class="problem">{problem}</p>{/if}
		<div class="row">
			<button type="submit" disabled={phase === 'sending' || !!problem || !network.online}>
				{WORDS.send}
			</button>
			<button type="button" disabled={phase === 'sending'} onclick={() => void again()}>
				{WORDS.retake}
			</button>
		</div>
	{:else}
		<p><a class="link" href={resolve('/(app)/instants')}>{WORDS.title}</a></p>
	{/if}

	<p role="status" class="status">{status}</p>
	<p role="alert" class="problem">{alert}</p>
</form>

<style>
	.capture {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: 0 var(--gutter);
		max-inline-size: var(--column);
		overflow-wrap: anywhere;
	}
	.notice {
		margin: 0;
		color: var(--text-muted);
	}
	.frame {
		inline-size: 100%;
		max-block-size: 60dvh;
		object-fit: contain;
		border-radius: var(--radius);
		background: var(--placeholder);
	}
	input[type='text'] {
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-size: max(1rem, 16px);
	}
	.count {
		margin: 0;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.count.over,
	.problem {
		margin: 0;
		color: var(--accent);
	}
	.status {
		margin: 0;
		min-block-size: 1.5em;
	}
	.row {
		display: flex;
		gap: var(--space-2);
	}
	button,
	.link {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		text-decoration: none;
		cursor: pointer;
	}
	button:disabled {
		opacity: 0.6;
	}
	button:focus-visible,
	input:focus-visible,
	.link:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
</style>
