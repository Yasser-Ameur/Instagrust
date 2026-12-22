<script lang="ts">
	// Create a photo post: pick, drop or take a photo; it is prepared on the device (normalizePhoto)
	// and uploaded at once, while the caption is written. Share is enabled once the upload is
	// complete; the post may be created while the server still processes the photo (DESIGN 4.9.2),
	// and the author then sees it in their grid with a processing badge (PRD section 6).
	//
	// The flow lives in #lib/media/post_flow.ts as a state machine; this page only runs its effects
	// and sends their outcomes back, each tagged with the generation of the choice it belongs to.
	import '#lib/auth/forms.css';
	import { onDestroy, onMount, tick } from 'svelte';
	import { beforeNavigate, goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api } from '#lib/api/client.ts';
	import type { MediaView, StorageView } from '#lib/api/types.ts';
	import { armUnlock } from '#lib/auth/errors.ts';
	import { me, refreshMe } from '#lib/auth/session.svelte.ts';
	import { profileHref } from '#lib/feed/links.ts';
	import { profileAfterShare } from '#lib/feed/kept_grid.ts';
	import { usageLine } from '#lib/media/messages.ts';
	import { normalizePhoto } from '#lib/media/normalize.ts';
	import { createPhotoPost } from '#lib/media/post.ts';
	import { initialFlow, step, type Effect, type FlowEvent } from '#lib/media/post_flow.ts';
	import { CAPTION_MAX, codePoints } from '#lib/media/text.ts';
	import { sleep, uploadFile } from '#lib/media/upload.ts';
	import UploadProgress from '#lib/media/UploadProgress.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import { canGoBack } from '#lib/feed/history.ts';

	const ACCEPT = 'image/jpeg,image/png,image/webp,image/heic,image/heif';
	const LEAVE =
		'Your photo is still uploading. If you leave, the upload stops and nothing is posted. Leave anyway?';
	const number = new Intl.NumberFormat('en-US');
	// How often and how long the page reads GET /media for a photo still processing.
	const WATCH_EVERY_MS = 2000;
	const WATCH_FOR_MS = 120_000;

	// The three steps of the flow: choose a photo, look at it, write the caption and share. The
	// flow's own phases are unchanged; this only says which part of the page shows.
	let stage = $state<'pick' | 'preview' | 'caption'>('pick');
	let flow = $state(initialFlow(null));
	let checked = $state(false);
	let caption = $state('');
	let dragging = $state(false);
	let canCapture = $state(false);
	let locked = $state(false);
	let destroyed = false;
	// One abort controller per generation; not state, so a plain record.
	const controllers: Record<number, AbortController> = {};
	let cancelUnlock = () => {};

	const count = $derived(codePoints(caption));
	const countText = $derived(`${number.format(count)} / ${number.format(CAPTION_MAX)}`);
	const inFlight = $derived(flow.phase === 'preparing' || flow.phase === 'uploading');

	function dispatch(event: FlowEvent): void {
		const out = step(flow, event, new Date());
		flow = out.state;
		for (const effect of out.effects) run(effect);
	}

	function controller(gen: number): AbortController {
		return (controllers[gen] ??= new AbortController());
	}

	function run(effect: Effect): void {
		switch (effect.type) {
			case 'prepare': {
				const { gen, file } = effect;
				controller(gen);
				normalizePhoto(file, { signal: controller(gen).signal }).then(
					(blob) => {
						// A page already left makes no URL at all.
						if (destroyed) return;
						dispatch({ type: 'prepared', gen, blob, url: URL.createObjectURL(blob) });
					},
					(error) => dispatch({ type: 'prepare_failed', gen, error })
				);
				break;
			}
			case 'upload': {
				const { gen, blob, uploadId } = effect;
				uploadFile(
					blob,
					'post_image',
					(sent, total) => dispatch({ type: 'progress', gen, sent, total }),
					{ signal: controller(gen).signal, uploadId: uploadId ?? undefined }
				).then(
					(result) =>
						result.media
							? dispatch({ type: 'uploaded', gen, media: result.media })
							: dispatch({ type: 'upload_failed', gen, error: null }),
					(error) => dispatch({ type: 'upload_failed', gen, error })
				);
				break;
			}
			case 'abort':
				controllers[effect.gen]?.abort();
				delete controllers[effect.gen];
				break;
			case 'revoke':
				URL.revokeObjectURL(effect.url);
				break;
			case 'watch':
				watch(effect.gen, effect.mediaId);
				break;
			case 'post': {
				const { gen, mediaId, caption: text } = effect;
				createPhotoPost(mediaId, text).then(
					() => dispatch({ type: 'posted', gen }),
					(error) => dispatch({ type: 'post_failed', gen, error })
				);
				break;
			}
			case 'open_profile':
				openProfile();
				break;
			case 'lock':
				locked = true;
				cancelUnlock();
				cancelUnlock = armUnlock(effect.ms, () => (locked = false));
				break;
			case 'focus':
				if (effect.id === 'new-caption' && flow.preview) stage = 'caption';
				tick().then(() => document.getElementById(effect.id)?.focus());
				break;
			case 'refresh_storage':
				loadStorage();
				break;
		}
	}

	// Reads the medium until it is ready or failed, for as long as the choice is current; a failed
	// read is tried again at the next turn.
	async function watch(gen: number, mediaId: string): Promise<void> {
		const signal = controller(gen).signal;
		const until = Date.now() + WATCH_FOR_MS;
		while (!destroyed && flow.gen === gen && Date.now() < until) {
			try {
				await sleep(WATCH_EVERY_MS, signal);
				const media = await api<MediaView>(
					'GET',
					`/media/${encodeURIComponent(mediaId)}`,
					undefined,
					{
						signal
					}
				);
				dispatch({ type: 'media', gen, media });
				if (media.state === 'ready' || media.state === 'failed') return;
			} catch {
				if (signal.aborted) return;
			}
		}
	}

	// The author's profile, where failed posts are deleted (the cap on unfinished posts).
	const ownProfile = $derived(me.value ? profileHref(me.value.user.username) : null);

	async function openProfile(): Promise<void> {
		// The profile shows the new post, with a processing badge while the photo is processed; a
		// profile kept from earlier would miss it, so it reads its first page again.
		const target = profileAfterShare(me.value?.user.username) ?? resolve('/(app)');
		// A client built without the profile route (an older version still open) refuses the
		// navigation; a full page load then asks the server for the current app.
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- the profile route belongs to another part of the app and the app has no base path
		await goto(target).catch(() => location.assign(target));
	}

	async function loadStorage(): Promise<void> {
		try {
			const storage = await api<StorageView>('GET', '/me/storage');
			if (!destroyed) dispatch({ type: 'storage', storage });
		} catch {
			// The usage line is a convenience; the server checks the quotas at upload.
		}
	}

	onMount(() => {
		canCapture = matchMedia('(pointer: coarse)').matches;
		(async () => {
			if (!me.value) await refreshMe().catch(() => {});
			checked = true;
			if (me.value) await loadStorage();
		})();
	});

	onDestroy(() => {
		destroyed = true;
		dispatch({ type: 'leave' });
		cancelUnlock();
	});

	// Closing or reloading the tab gets the browser's own prompt; a link in the app gets ours.
	beforeNavigate((navigation) => {
		if (!inFlight) return;
		if (navigation.type === 'leave') navigation.cancel();
		else if (!confirm(LEAVE)) navigation.cancel();
	});

	function picked(event: Event): void {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		input.value = '';
		if (file) dispatch({ type: 'choose', file });
	}

	function dragOver(event: DragEvent): void {
		if (!event.dataTransfer?.types.includes('Files')) return;
		event.preventDefault();
		event.dataTransfer.dropEffect = 'copy';
		dragging = true;
	}

	function drop(event: DragEvent): void {
		event.preventDefault();
		dragging = false;
		const file = event.dataTransfer?.files[0];
		if (file) dispatch({ type: 'choose', file });
	}

	function submit(event: SubmitEvent): void {
		event.preventDefault();
		if (locked) return;
		dispatch({ type: 'submit', caption });
	}

	// A photo chosen moves the page to its preview; no photo (cancelled, or failed) goes back to the
	// choice.
	$effect(() => {
		if (!flow.preview) stage = 'pick';
		else if (stage === 'pick') stage = 'preview';
	});

	function back(): void {
		if (stage === 'caption') stage = 'preview';
		else if (
			stage === 'preview' &&
			!inFlight &&
			flow.phase !== 'posting' &&
			flow.phase !== 'posted'
		)
			dispatch({ type: 'cancel' });
		else if (canGoBack()) history.back();
		else void goto(resolve('/(app)'));
	}

	function describedBy(...ids: (string | false)[]): string {
		return ids.filter(Boolean).join(' ');
	}
</script>

<svelte:head>
	<title>New post · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="new" aria-labelledby="new-title">
	{#if checked && !me.value}
		<h1 id="new-title" class="visually-hidden">New post</h1>
		<p class="auth-alert">You are signed out. Sign in again.</p>
		<p class="auth-alt"><a href={resolve('/(auth)/login')}>Sign in</a></p>
	{:else}
		<!-- The bar keeps its place through all three steps: Back at the start, Next or Share at the end. -->
		<div class="bar">
			<button class="back" type="button" onclick={back}>
				<NavIcon name={stage === 'pick' ? 'close' : 'back'} />
				<span class="visually-hidden">{stage === 'pick' ? 'Close' : 'Back'}</span>
			</button>
			<h1 id="new-title">New post</h1>
			<!-- Both stay in the page; the one that does not belong to this step is hidden. -->
			<button
				class="go"
				type="button"
				hidden={stage === 'caption'}
				disabled={stage !== 'preview'}
				onclick={() => (stage = 'caption')}
			>
				Next
			</button>
			<button
				class="go"
				type="submit"
				form="new-form"
				hidden={stage !== 'caption'}
				disabled={flow.phase !== 'uploaded' || locked}
			>
				{flow.phase === 'posting' || flow.phase === 'posted' ? 'Sharing…' : 'Share'}
			</button>
		</div>

		<div id="new-alert" role="alert" tabindex="-1">
			{#if flow.alert && flow.alertLink === 'profile' && ownProfile}
				{@const [before, after] = flow.alert.split('your profile')}
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- profileHref builds the path from a checked username -->
				<p class="auth-alert">{before}<a href={ownProfile}>your profile</a>{after}</p>
			{:else if flow.alert}<p class="auth-alert">{flow.alert}</p>{/if}
		</div>
		<p id="new-status" class="visually-hidden" role="status">{flow.status}</p>

		<form id="new-form" novalidate onsubmit={submit}>
			<div
				class="drop"
				class:dragging
				class:has-preview={!!flow.preview}
				hidden={stage === 'caption'}
				role="group"
				aria-labelledby="new-photo-heading"
				ondragover={dragOver}
				ondragleave={() => (dragging = false)}
				ondrop={drop}
			>
				<p id="new-photo-heading" class="visually-hidden">Photo</p>
				<div class="canvas">
					{#if flow.preview}
						<img
							class="preview"
							decoding="async"
							src={flow.preview}
							alt="Preview of the post, as it will be uploaded"
						/>
					{:else}
						<span class="canvas-icon"><NavIcon name="image" size={44} /></span>
						<p class="auth-hint">
							<span class="pointer-only">Drag a photo here, or choose one.</span>
							<span class="touch-only">Choose a photo or take one.</span>
							JPEG, PNG, WebP or HEIC.
						</p>
					{/if}
				</div>
				<div class="pick">
					<input
						id="new-photo"
						class="visually-hidden"
						type="file"
						accept={ACCEPT}
						disabled={flow.phase === 'posting' || flow.phase === 'posted'}
						aria-describedby="new-usage"
						onchange={picked}
					/>
					<label class={flow.preview ? 'auth-secondary' : 'auth-button primary'} for="new-photo">
						{flow.preview ? 'Choose another photo' : 'Choose a photo'}
					</label>
					{#if canCapture}
						<input
							id="new-capture"
							class="visually-hidden"
							type="file"
							accept="image/*"
							capture="environment"
							disabled={flow.phase === 'posting' || flow.phase === 'posted'}
							onchange={picked}
						/>
						<label class="auth-secondary" for="new-capture">Take a photo</label>
					{/if}
				</div>
				{#if flow.phase === 'preparing'}
					<p class="auth-hint">Preparing the photo…</p>
				{:else if flow.phase === 'uploading'}
					<UploadProgress
						sent={flow.sent}
						total={flow.total}
						label="Upload progress"
						oncancel={() => dispatch({ type: 'cancel' })}
					/>
				{:else if flow.phase === 'stalled'}
					<div class="pick">
						<button
							class="auth-secondary"
							type="button"
							disabled={locked}
							onclick={() => dispatch({ type: 'retry' })}
						>
							Try again
						</button>
						<button
							class="auth-secondary"
							type="button"
							onclick={() => dispatch({ type: 'cancel' })}
						>
							Cancel upload
						</button>
					</div>
				{:else if flow.phase === 'uploaded' || flow.phase === 'posting'}
					<p class="auth-hint">{flow.status}</p>
				{/if}
				<p id="new-usage" class="auth-hint usage">{flow.storage ? usageLine(flow.storage) : ''}</p>
			</div>

			<div class="caption-stage" hidden={stage !== 'caption'}>
				<div class="caption-row">
					{#if flow.preview}
						<img class="thumb" src={flow.preview} alt="" />
					{/if}
					<div class="auth-field">
						<label class="visually-hidden" for="new-caption">Caption</label>
						<textarea
							id="new-caption"
							dir="auto"
							autocapitalize="sentences"
							enterkeyhint="enter"
							rows="5"
							placeholder="Write a caption"
							aria-invalid={flow.captionError ? 'true' : undefined}
							aria-describedby={describedBy(
								'new-caption-count',
								!!flow.captionError && 'new-caption-error'
							)}
							bind:value={caption}
							oninput={() => (flow.captionError = '')}></textarea>
					</div>
				</div>
				<p id="new-caption-count" class="auth-hint count" class:over={count > CAPTION_MAX}>
					{countText}
				</p>
				{#if flow.captionError}
					<p class="auth-error" id="new-caption-error">{flow.captionError}</p>
				{/if}
				{#if inFlight}
					<p class="auth-hint after">You can write the caption while the photo uploads.</p>
				{/if}
				{#if flow.phase === 'uploading'}
					<UploadProgress
						sent={flow.sent}
						total={flow.total}
						label="Upload progress"
						oncancel={() => dispatch({ type: 'cancel' })}
					/>
				{/if}
			</div>
		</form>
	{/if}
</section>

<style>
	.new {
		max-inline-size: 36rem;
		margin-inline: auto;
		padding-block: 0;
	}
	/* The bar of the three steps: fixed in height and place whichever stage shows. */
	.bar {
		display: grid;
		grid-template-columns: var(--touch) minmax(0, 1fr) auto;
		align-items: center;
		gap: var(--space-2);
		position: sticky;
		inset-block-start: 0;
		z-index: 4;
		min-block-size: calc(var(--topbar) + env(safe-area-inset-top));
		padding: env(safe-area-inset-top) var(--space-1) 0 var(--space-1);
		padding-inline-end: var(--gutter);
		background: var(--bg);
		border-block-end: 1px solid var(--hairline);
	}
	h1 {
		margin: 0;
		font-size: var(--text-base);
		font-weight: 700;
		text-align: center;
	}
	.back {
		display: grid;
		place-items: center;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		background: none;
		color: var(--text);
		cursor: pointer;
	}
	.go {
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
	.go:disabled {
		color: var(--text-muted);
		opacity: 0.6;
		cursor: not-allowed;
	}
	form {
		padding: var(--space-3) var(--gutter) var(--space-5);
	}
	/* From 768 px the page is a centred card: 640 px wide, a 44 px title bar with a hairline. */
	@media (min-width: 768px) {
		.new {
			max-inline-size: 640px;
			margin-block: var(--space-5);
			border: 1px solid var(--hairline);
			border-radius: var(--radius);
			overflow: clip;
		}
		.bar {
			position: static;
			min-block-size: 44px;
			padding-block-start: 0;
		}
	}
	/* A touch screen has nothing to drag from: it is told to choose a photo instead. */
	.touch-only {
		display: none;
	}
	@media (hover: none) and (pointer: coarse) {
		.pointer-only {
			display: none;
		}
		.touch-only {
			display: inline;
		}
	}
	/* The storage line arrives after the page: its two lines are held from the start, so the
	   caption and the Share button below it do not move when it comes. */
	.usage {
		min-block-size: 3em;
		min-block-size: 2lh;
	}
	.drop {
		margin: 0;
	}
	.drop[hidden],
	.caption-stage[hidden] {
		display: none;
	}
	/* One large square for the choice and for the preview alike, so moving between them moves
	   nothing; the photo sits whole inside it. */
	.canvas {
		display: grid;
		place-items: center;
		align-content: center;
		gap: var(--space-2);
		aspect-ratio: 1;
		max-block-size: calc(var(--window-height) * 0.6);
		margin-inline: auto;
		overflow: hidden;
		border: 2px dashed var(--border);
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		text-align: center;
	}
	.drop.has-preview .canvas {
		border: 0;
		background: #0a0a0a;
	}
	.drop.dragging .canvas {
		border-color: var(--accent);
	}
	.canvas-icon {
		display: grid;
		place-items: center;
		color: var(--text-muted);
	}
	.canvas .auth-hint {
		padding-inline: var(--space-4);
	}
	.preview {
		display: block;
		inline-size: 100%;
		block-size: 100%;
		max-block-size: calc(var(--window-height) * 0.6);
		object-fit: contain;
	}
	/* As wide as its buttons while they fit on one line, as wide as the form once they wrap: each
	   button grows to fill its line, so buttons that stack share one width. */
	.pick {
		display: flex;
		inline-size: fit-content;
		max-inline-size: 100%;
		flex-wrap: wrap;
		gap: var(--space-2);
		margin: var(--space-3) 0 0;
	}
	.pick > :is(label, button) {
		flex: 1 1 auto;
	}
	.primary {
		inline-size: auto;
		background: var(--accent);
		color: var(--on-accent);
	}
	.pick :global(.auth-secondary) {
		border: 0;
		background: var(--placeholder);
		color: var(--text);
	}
	/* The file input is hidden from sight but keeps keyboard focus; its label shows the ring. */
	.pick input:focus-visible + label {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	.pick input:disabled + label {
		opacity: 0.55;
		cursor: not-allowed;
	}
	/* A phone has nothing to drop on: a plain block, and the two buttons share the width. */
	@media (max-width: 767.98px) {
		.canvas {
			border: 0;
		}
		.pick {
			inline-size: 100%;
		}
		.pick > :is(label, button) {
			flex: 1 1 0;
			text-align: center;
		}
	}
	.caption-row {
		display: flex;
		align-items: flex-start;
		gap: var(--space-3);
	}
	.thumb {
		flex: none;
		inline-size: 72px;
		block-size: 72px;
		border-radius: var(--radius-sm);
		object-fit: cover;
	}
	.caption-row .auth-field {
		flex: 1;
		margin: 0;
	}
	textarea {
		inline-size: 100%;
		min-block-size: calc(var(--touch) * 2);
		padding: var(--space-2) 0;
		border: 0;
		border-radius: 0;
		background: transparent;
		color: var(--text);
		font: inherit;
		font-size: max(1rem, 16px);
		resize: none;
	}
	textarea::placeholder {
		color: var(--text-muted);
	}
	textarea[aria-invalid='true'] {
		outline: 2px solid var(--accent);
	}
	.count {
		padding-block: var(--space-2);
		border-block-start: 1px solid var(--hairline);
		text-align: end;
	}
	.over {
		color: var(--accent);
		font-weight: 600;
	}
	.after {
		margin-block-start: var(--space-2);
	}
	/* In a short window (the short screen class of the shell, window_size.ts) the room above the
	   keyboard is 144 px at 568 x 320: the caption holds two lines, so it, its count and Share fit
	   the room together. Longer text scrolls inside the caption, which can still be dragged taller. */
	:global(:root.short-screen) textarea {
		min-block-size: var(--touch);
		block-size: calc(2lh + 2 * var(--space-2) + 2px);
	}
</style>
