<script lang="ts">
	// Create a photo, video, reel or story post from the camera or from a file (the kind comes from
	// `?kind=`, video by default). The camera takes a photo, or records with MediaRecorder up to
	// 60 s in the type the browser records, read back from the recorder. A file can always be
	// chosen instead, which is the way forward from every camera failure. The medium is prepared
	// (a photo goes through normalizePhoto, a video is checked for its length and, for a reel, its
	// shape), uploaded at once with the purpose of its kind, and Share creates the post.
	import '#lib/auth/forms.css';
	import { onDestroy, onMount, tick } from 'svelte';
	import { beforeNavigate, goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api } from '#lib/api/client.ts';
	import type { MediaView, StorageView } from '#lib/api/types.ts';
	import { me, refreshMe } from '#lib/auth/session.svelte.ts';
	import { CameraError, takePhoto, type Facing } from '#lib/capture/camera.ts';
	import {
		CameraSession,
		cameraCount,
		facingFor,
		nothingChosen
	} from '#lib/capture/camera_session.ts';
	import { leaveQuestion, type CapturePhase } from '#lib/capture/leave.ts';
	import {
		NOT_A_VIDEO,
		NO_RECORDER,
		PARTIAL_RECORDING,
		RECORDING_FAILED,
		REEL_NOT_VERTICAL,
		SWITCH_FAILED,
		WAITING_FOR_CAMERA,
		cameraMessage,
		capturePostMessage,
		captureUploadMessage,
		wrongMedium
	} from '#lib/capture/messages.ts';
	import {
		KINDS,
		acceptFor,
		createPost,
		mediaKindOf,
		purposeFor,
		type MediaKind,
		type PostKind
	} from '#lib/capture/purpose.ts';
	import {
		RecordingCancelled,
		probeRecorderType,
		record,
		recordingLabel,
		recordingLimitMs,
		uploadTypeOf,
		type Recording
	} from '#lib/capture/recorder.ts';
	import { videoProblem, type FileShape, type RecordedShape } from '#lib/capture/video_checks.ts';
	import { profileAfterShare } from '#lib/feed/kept_grid.ts';
	import { videoLengthHint, videoLimitMs } from '#lib/limits.ts';
	import { keptMeta, loadMeta } from '#lib/meta.ts';
	import {
		mediaFailureMessage,
		normalizeMessage,
		progressAnnouncement,
		quotaBlock,
		quotaMessage,
		usageLine
	} from '#lib/media/messages.ts';
	import { NormalizeError, normalizePhoto } from '#lib/media/normalize.ts';
	import { CAPTION_MAX, captionProblem, codePoints } from '#lib/media/text.ts';
	import { UploadFailure, sleep, uploadFile } from '#lib/media/upload.ts';
	import UploadProgress from '#lib/media/UploadProgress.svelte';

	const NAMES: Record<PostKind, string> = {
		photo: 'Photo',
		video: 'Video',
		reel: 'Reel',
		story: 'Story'
	};
	const TITLES: Record<PostKind, string> = {
		photo: 'New photo',
		video: 'New video',
		reel: 'New reel',
		story: 'New story'
	};
	const WATCH_EVERY_MS = 2000;
	const WATCH_FOR_MS = 120_000;
	const number = new Intl.NumberFormat('en-US');

	// Read once as the page starts: the app renders in the browser only (DESIGN 4.6).
	const asked = new URLSearchParams(globalThis.location?.search ?? '').get('kind');
	let kind: PostKind = $state(KINDS.includes(asked as PostKind) ? (asked as PostKind) : 'video');
	let phase = $state<CapturePhase>('empty');
	let medium: MediaKind | null = $state(null);
	let preview: string | null = $state(null);
	let blob: Blob | null = null;
	let uploadId: string | null = null;
	let mediaId: string | null = null;
	let sent = $state(0);
	let total = $state(0);
	let announced = -1;
	let alert = $state('');
	let status = $state('');
	let caption = $state('');
	let captionError = $state('');
	let storage: StorageView | null = $state(null);
	let recorderType: string | null = $state(null);
	let elapsed = $state(0);
	// The answer of GET /meta, for the length of a video the operator allows.
	let meta = $state(keptMeta());
	const videoMs = $derived(videoLimitMs(meta));
	let facing: Facing = 'environment';
	let cameras = $state(1);
	// The camera's picture is wider than tall: a reel is warned before it is recorded.
	let wide = $state(false);
	// A recording the camera cut short, kept until the reader uses or discards it.
	let partial: { file: File; recorded: RecordedShape } | null = null;

	const session = new CameraSession({ onEnded: cameraEnded });
	let live: HTMLVideoElement | undefined = $state();
	let kinds: HTMLFieldSetElement | undefined;
	let recording: Recording | null = null;
	let ticker: ReturnType<typeof setInterval> | undefined;
	// The page's turn: raised whenever what the reader is doing changes (a new choice, the camera
	// closed). Every step that waits compares the turn it took at the click.
	let gen = 0;
	// A photo is being taken: Close, Switch camera and the kinds wait for it.
	let taking = $state(false);
	let controller: AbortController | null = null;
	let gone = false;

	const busy = $derived(
		phase === 'preparing' || phase === 'uploading' || phase === 'recording' || phase === 'opening'
	);
	const settled = $derived(phase === 'posting' || phase === 'posted');
	const viewing = $derived(phase === 'opening' || phase === 'camera' || phase === 'recording');
	const chosen = $derived(!viewing && phase !== 'empty' && phase !== 'partial');
	const takesPhoto = $derived(kind === 'photo' || kind === 'story');
	const takesVideo = $derived(kind !== 'photo');
	const count = $derived(codePoints(caption));
	const pickLabel = $derived(
		kind === 'photo'
			? 'Choose a photo'
			: kind === 'story'
				? 'Choose a photo or video'
				: 'Choose a video'
	);

	function say(text: string): void {
		alert = text;
		void tick().then(() => document.getElementById('capture-alert')?.focus());
	}

	// Back to nothing chosen, the running work of the old choice stopped and its preview revoked.
	function reset(): void {
		gen++;
		controller?.abort();
		controller = null;
		if (preview) URL.revokeObjectURL(preview);
		preview = null;
		blob = null;
		medium = null;
		uploadId = null;
		mediaId = null;
		sent = 0;
		total = 0;
		announced = -1;
		status = '';
		phase = nothingChosen(session);
	}

	// Opens the camera facing the given way. The camera's box is in place from the click, so the
	// picture arriving moves nothing; a stream that arrives after the reader moved on is closed.
	// Switching (from an open camera) falls back to the camera that worked when the other cannot
	// be opened.
	async function startCamera(face: Facing = facingFor(kind)): Promise<void> {
		if (phase === 'opening' || phase === 'recording' || taking) return;
		alert = '';
		const switching = phase === 'camera';
		const from = facing;
		const before = switching ? 'empty' : phase;
		const mine = gen;
		phase = 'opening';
		let stream: MediaStream | null;
		let switched = true;
		try {
			if (switching) ({ stream, switched } = await session.switchTo(takesVideo, face, from));
			else stream = await session.open(takesVideo, face);
		} catch (e) {
			if (gone || mine !== gen || phase !== 'opening') return;
			phase = before;
			say(cameraMessage(e instanceof CameraError ? e.problem : 'failed'));
			return;
		}
		if (!stream || gone || mine !== gen || phase !== 'opening') return;
		facing = switched ? face : from;
		phase = 'camera';
		const settings = stream.getVideoTracks()[0]?.getSettings?.() ?? {};
		wide = !!settings.width && !!settings.height && settings.width >= settings.height;
		await tick();
		if (live && !gone) {
			live.srcObject = stream;
			await live.play().catch(() => {});
		}
		if (switched) status = 'The camera is on.';
		else say(SWITCH_FAILED);
		const n = await cameraCount();
		if (!gone) cameras = n;
	}

	// Closes the camera and its view; a recording in progress is thrown away.
	function stopCamera(): void {
		gen++;
		recording?.cancel();
		recording = null;
		clearInterval(ticker);
		session.close();
		if (viewing) phase = 'empty';
	}

	// The camera's picture ended by itself: a recording keeps what it has for the reader to decide,
	// anything else closes with a sentence. Nothing is sent by itself.
	function cameraEnded(): void {
		if (phase === 'recording' && recording) return recording.stop('ended');
		if (!viewing) return;
		stopCamera();
		say(cameraMessage('stopped'));
	}

	async function snap(): Promise<void> {
		const view = live;
		if (!view || !session.live()) {
			stopCamera();
			return say(cameraMessage('stopped'));
		}
		const mine = gen;
		taking = true;
		let file: File | null;
		try {
			file = await session.photo(() => takePhoto(view));
		} catch (e) {
			if (mine === gen && !gone)
				say(cameraMessage(e instanceof CameraError ? e.problem : 'failed'));
			return;
		} finally {
			taking = false;
		}
		// Taken after the camera was closed or the page moved on: thrown away, never sent.
		if (!file || gone || mine !== gen) return;
		stopCamera();
		void use(file);
	}

	function startRecording(): void {
		const stream = session.stream;
		if (!stream || recorderType === null || phase !== 'camera') return;
		alert = '';
		try {
			recording = record(stream, recorderType, undefined, recordingLimitMs(videoMs));
		} catch {
			say(RECORDING_FAILED);
			return;
		}
		phase = 'recording';
		elapsed = 0;
		const began = performance.now();
		const settings = stream.getVideoTracks()[0]?.getSettings?.() ?? {};
		ticker = setInterval(() => (elapsed = performance.now() - began), 250);
		status = 'Recording.';
		recording.done.then(
			({ file, by }) => {
				clearInterval(ticker);
				recording = null;
				if (gone) return;
				const recorded = {
					ms: performance.now() - began,
					width: settings.width,
					height: settings.height
				};
				session.close();
				if (by === 'ended') {
					partial = { file, recorded };
					phase = 'partial';
					return say(PARTIAL_RECORDING);
				}
				phase = 'empty';
				status = 'Recording stopped.';
				void use(file, recorded);
			},
			(e) => {
				clearInterval(ticker);
				recording = null;
				if (gone || e instanceof RecordingCancelled) return;
				phase = session.live() ? 'camera' : 'empty';
				say(RECORDING_FAILED);
			}
		);
	}

	// The duration and size of a video as the file states them (a recorded WebM states no duration),
	// or null when this browser cannot read it.
	function measure(url: string): Promise<FileShape> {
		return new Promise((done) => {
			const v = document.createElement('video');
			const finish = (value: FileShape) => {
				clearTimeout(timer);
				v.removeAttribute('src');
				v.load();
				done(value);
			};
			const timer = setTimeout(() => finish(null), 5000);
			v.preload = 'metadata';
			v.muted = true;
			v.onloadedmetadata = () =>
				finish({ seconds: v.duration, width: v.videoWidth, height: v.videoHeight });
			v.onerror = () => finish(null);
			v.src = url;
		});
	}

	// A chosen or captured file: checked, prepared and uploaded.
	async function use(file: File, recorded?: RecordedShape): Promise<void> {
		if (gone) return;
		partial = null;
		reset();
		const mine = gen;
		alert = '';
		const media = mediaKindOf(file.type);
		const purpose = media ? purposeFor(kind, media) : null;
		if (!media || !purpose) return say(wrongMedium(kind));
		phase = 'preparing';
		medium = media;
		status = media === 'image' ? 'Preparing the photo.' : 'Checking the video.';
		const c = (controller = new AbortController());
		let prepared: Blob;
		if (media === 'image') {
			try {
				prepared = await normalizePhoto(file, { signal: c.signal });
			} catch (e) {
				if (mine !== gen) return;
				reset();
				return say(
					normalizeMessage(e instanceof NormalizeError ? e : new NormalizeError('unreadable'))
				);
			}
		} else {
			const type = uploadTypeOf(file.type);
			if (!type) {
				reset();
				return say(NOT_A_VIDEO);
			}
			prepared = file.type === type ? file : new File([file], file.name, { type });
		}
		if (mine !== gen) return;
		const url = URL.createObjectURL(prepared);
		preview = url;
		if (media === 'video') {
			const shape = await measure(url);
			if (mine !== gen) return;
			const problem = videoProblem(kind, shape, recorded, videoMs);
			if (problem) {
				reset();
				return say(mediaFailureMessage(problem, 'video'));
			}
		}
		const quota = quotaBlock(storage, prepared.size);
		if (quota) {
			reset();
			return say(quotaMessage(quota, storage, new Date()));
		}
		blob = prepared;
		total = prepared.size;
		void send(purpose);
	}

	async function send(purpose: NonNullable<ReturnType<typeof purposeFor>>): Promise<void> {
		if (!blob) return;
		const mine = gen;
		const c = (controller = new AbortController());
		phase = 'uploading';
		alert = '';
		announced = -1;
		try {
			const result = await uploadFile(
				blob,
				purpose,
				(s, t) => {
					if (mine !== gen) return;
					sent = s;
					total = t;
					const a = progressAnnouncement(announced, s, t);
					announced = a.step;
					if (a.text) status = a.text;
				},
				{ signal: c.signal, uploadId: uploadId ?? undefined }
			);
			if (mine !== gen) return;
			const m = result.media;
			if (!m) throw new UploadFailure('server');
			uploaded(m);
		} catch (e) {
			if (mine !== gen || c.signal.aborted) return;
			const f = e instanceof UploadFailure ? e : new UploadFailure('server');
			const text = captureUploadMessage(f, storage, new Date());
			if (
				f.kind === 'network' ||
				f.kind === 'unavailable' ||
				f.kind === 'busy' ||
				f.kind === 'open_uploads'
			) {
				uploadId = f.uploadId;
				phase = 'stalled';
				status = '';
				say(text);
				return;
			}
			reset();
			say(text);
		}
	}

	function uploaded(m: MediaView): void {
		if (m.state === 'failed') {
			reset();
			return say(mediaFailureMessage(m.failure ?? 'internal', m.kind));
		}
		mediaId = m.id;
		uploadId = null;
		phase = 'uploaded';
		status =
			m.state === 'ready'
				? 'Uploaded. Add a caption, then share it.'
				: 'Uploaded. It is still being processed: you can share it now, and the post appears when processing ends.';
		void loadStorage();
		if (m.state !== 'ready') void watch(gen, m.id);
	}

	// Reads the medium while it processes, so a failure shows before Share.
	async function watch(mine: number, id: string): Promise<void> {
		const signal = controller?.signal;
		const until = Date.now() + WATCH_FOR_MS;
		while (!gone && mine === gen && Date.now() < until) {
			try {
				await sleep(WATCH_EVERY_MS, signal);
				const m = await api<MediaView>('GET', `/media/${encodeURIComponent(id)}`, undefined, {
					signal
				});
				if (mine !== gen || phase !== 'uploaded') return;
				if (m.state === 'failed') {
					reset();
					return say(mediaFailureMessage(m.failure ?? 'internal', m.kind));
				}
				if (m.state === 'ready') {
					status = 'Processing is done. It is ready to share.';
					return;
				}
			} catch {
				if (signal?.aborted) return;
			}
		}
	}

	function retry(): void {
		const purpose = medium ? purposeFor(kind, medium) : null;
		if (phase === 'stalled' && purpose) void send(purpose);
	}

	async function share(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (phase !== 'uploaded' || !mediaId) return;
		const problem = captionProblem(caption);
		if (problem) {
			captionError = problem;
			await tick();
			document.getElementById('capture-caption')?.focus();
			return;
		}
		const mine = gen;
		phase = 'posting';
		status = 'Sharing the post.';
		try {
			await createPost(kind, mediaId, caption);
		} catch (e) {
			if (mine !== gen) return;
			phase = 'uploaded';
			status = '';
			return say(capturePostMessage(e));
		}
		phase = 'posted';
		status = 'Post shared.';
		if (preview) URL.revokeObjectURL(preview);
		preview = null;
		// The reader already went elsewhere: the post is made, and they stay where they are.
		if (gone) return;
		const target = profileAfterShare(me.value?.user.username) ?? resolve('/(app)');
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- the profile route belongs to another part of the app and the app has no base path
		await goto(target).catch(() => location.assign(target));
	}

	async function loadStorage(): Promise<void> {
		try {
			const s = await api<StorageView>('GET', '/me/storage');
			if (!gone) storage = s;
		} catch {
			// The usage line is a convenience; the server checks the quotas at upload.
		}
	}

	function picked(event: Event): void {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		input.value = '';
		if (!file || gone || phase === 'recording' || taking) return;
		// Picked while the camera opens: the file is used and the opening is called off.
		stopCamera();
		void use(file);
	}

	onMount(() => {
		// The radios hold the kind from here on: only a click on one changes it.
		for (const radio of kinds?.querySelectorAll('input') ?? [])
			radio.checked = radio.value === kind;
		recorderType = probeRecorderType(globalThis.MediaRecorder);
		void loadMeta().then((answer) => (meta = answer ?? meta));
		(async () => {
			if (!me.value) await refreshMe().catch(() => {});
			if (me.value) await loadStorage();
		})();
	});

	onDestroy(() => {
		gone = true;
		clearInterval(ticker);
		recording?.cancel();
		session.destroy();
		gen++;
		controller?.abort();
		if (preview) URL.revokeObjectURL(preview);
	});

	beforeNavigate((navigation) => {
		const question = leaveQuestion(phase);
		if (!question) return;
		if (navigation.type === 'leave') navigation.cancel();
		else if (!confirm(question)) navigation.cancel();
	});
</script>

<svelte:head>
	<title>{TITLES[kind]} · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="auth capture" aria-labelledby="capture-title">
	<h1 id="capture-title">{TITLES[kind]}</h1>

	<div id="capture-alert" role="alert" tabindex="-1">
		{#if alert}<p class="auth-alert">{alert}</p>{/if}
	</div>
	<p class="visually-hidden" role="status">{status}</p>

	<fieldset
		class="kinds"
		bind:this={kinds}
		disabled={chosen || phase === 'recording' || phase === 'opening' || taking}
	>
		<legend>What to post</legend>
		{#each KINDS as k (k)}
			<label class="kind">
				<input
					type="radio"
					name="kind"
					value={k}
					onchange={() => {
						kind = k;
						// The microphone is asked for by kind, so the camera opens again for the new one.
						if (session.stream) stopCamera();
					}}
				/>
				<span>{NAMES[k]}</span>
			</label>
		{/each}
	</fieldset>

	<form novalidate onsubmit={share}>
		<div class="source" role="group" aria-labelledby="capture-source">
			<p id="capture-source" class="drop-title">
				{takesVideo && !takesPhoto
					? 'Video'
					: takesPhoto && !takesVideo
						? 'Photo'
						: 'Photo or video'}
			</p>

			{#if viewing}
				<div class="live-box">
					<video
						class="live"
						bind:this={live}
						muted
						playsinline
						aria-label="Camera view"
						onresize={() => {
							// The picture turned (the phone rotated, the revision's size changed): the reel
							// warning follows it.
							if (live?.videoWidth && live.videoHeight) wide = live.videoWidth >= live.videoHeight;
						}}
					></video>
					{#if phase === 'camera' && cameras > 1}
						<button
							class="switch"
							type="button"
							disabled={taking}
							onclick={() => startCamera(facing === 'user' ? 'environment' : 'user')}
						>
							Switch camera
						</button>
					{/if}
					{#if phase === 'camera' && kind === 'reel' && wide}
						<p class="warn">{REEL_NOT_VERTICAL}</p>
					{/if}
				</div>
				{#if phase === 'opening'}
					<p class="auth-hint" role="status">{WAITING_FOR_CAMERA}</p>
				{/if}
				{#if phase === 'recording'}
					<p class="auth-hint timer">
						<span class="dot" aria-hidden="true"></span>
						{recordingLabel(elapsed, recordingLimitMs(videoMs))}
					</p>
				{/if}
				<div class="pick">
					{#if phase === 'recording'}
						<button class="auth-secondary" type="button" onclick={() => recording?.stop()}>
							Stop recording
						</button>
					{:else}
						{#if takesPhoto}
							<button
								class="auth-secondary"
								type="button"
								disabled={phase !== 'camera'}
								onclick={snap}
							>
								Take photo
							</button>
						{/if}
						{#if takesVideo && recorderType !== null}
							<button
								class="auth-secondary"
								type="button"
								disabled={phase !== 'camera'}
								onclick={startRecording}
							>
								Start recording
							</button>
						{/if}
						<button class="auth-secondary" type="button" disabled={taking} onclick={stopCamera}>
							Close the camera
						</button>
					{/if}
				</div>
				{#if takesVideo && recorderType === null}
					<p class="auth-hint">{NO_RECORDER}</p>
				{/if}
			{:else if phase === 'partial'}
				<div class="pick">
					<button
						class="auth-secondary"
						type="button"
						onclick={() => partial && use(partial.file, partial.recorded)}
					>
						Use this recording
					</button>
					<button
						class="auth-secondary"
						type="button"
						onclick={() => {
							partial = null;
							phase = 'empty';
							alert = '';
						}}
					>
						Discard
					</button>
				</div>
			{:else if preview && medium === 'image'}
				<img class="preview" src={preview} alt="Preview of the post, as it will be uploaded" />
			{:else if preview}
				<video
					class="preview"
					src={preview}
					controls
					muted
					playsinline
					aria-label="Preview of the video"
				></video>
			{:else}
				<p class="auth-hint">
					Use the camera, or choose a file from this device.
					{#if takesVideo}{videoLengthHint(videoMs)}{/if}
					{#if kind === 'reel'}A reel is a vertical video.{/if}
				</p>
			{/if}

			<div class="pick">
				{#if !viewing}
					<button
						class="auth-secondary"
						type="button"
						disabled={busy || settled || phase === 'partial'}
						onclick={() => startCamera()}
					>
						{chosen ? 'Use the camera again' : 'Use the camera'}
					</button>
				{/if}
				<input
					id="capture-file"
					class="visually-hidden"
					type="file"
					accept={acceptFor(kind)}
					disabled={(busy && phase !== 'opening') || settled || taking}
					aria-describedby="capture-usage"
					onchange={picked}
				/>
				<label class="auth-secondary" for="capture-file">{pickLabel}</label>
			</div>

			{#if phase === 'preparing'}
				<p class="auth-hint">{status}</p>
			{:else if phase === 'uploading'}
				<UploadProgress
					{sent}
					{total}
					label="Upload progress"
					oncancel={() => {
						reset();
						status = 'Upload cancelled.';
					}}
				/>
			{:else if phase === 'stalled'}
				<div class="pick">
					<button class="auth-secondary" type="button" onclick={retry}> Try again </button>
					<button class="auth-secondary" type="button" onclick={reset}>Cancel upload</button>
				</div>
			{:else if phase === 'uploaded' || phase === 'posting'}
				<p class="auth-hint">{status}</p>
			{/if}
			<p id="capture-usage" class="auth-hint usage">{storage ? usageLine(storage) : ''}</p>
		</div>

		<div class="auth-field">
			<label for="capture-caption">Caption</label>
			<textarea
				id="capture-caption"
				dir="auto"
				autocapitalize="sentences"
				enterkeyhint="enter"
				rows="3"
				aria-invalid={captionError ? 'true' : undefined}
				aria-describedby={captionError ? 'capture-count capture-caption-error' : 'capture-count'}
				bind:value={caption}
				oninput={() => (captionError = '')}></textarea>
			<p id="capture-count" class="auth-hint" class:over={count > CAPTION_MAX}>
				{number.format(count)} / {number.format(CAPTION_MAX)}
			</p>
			{#if captionError}
				<p class="auth-error" id="capture-caption-error">{captionError}</p>
			{/if}
		</div>

		<button class="auth-button" type="submit" disabled={phase !== 'uploaded'}>
			{settled ? 'Sharing…' : 'Share'}
		</button>
	</form>
</section>

<style>
	.kinds {
		display: grid;
		grid-template-columns: repeat(4, minmax(0, 1fr));
		gap: var(--space-2);
		margin: 0 0 var(--space-4);
		padding: 0;
		border: 0;
	}
	.kinds legend {
		margin-block-end: var(--space-2);
		padding: 0;
		font-weight: 600;
	}
	.kind {
		position: relative;
		display: grid;
	}
	.kind input {
		position: absolute;
		inset: 0;
		margin: 0;
		opacity: 0;
		cursor: pointer;
	}
	.kind span {
		display: grid;
		place-items: center;
		min-block-size: var(--touch);
		padding: 0 var(--space-1);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font-weight: 600;
		text-align: center;
	}
	.kind input:checked + span {
		border: 2px solid var(--accent);
		color: var(--accent);
	}
	.kind input:focus-visible + span {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	.kinds:disabled .kind span {
		opacity: 0.55;
	}
	.source {
		margin: 0 0 var(--space-4);
		padding: var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
	}
	.drop-title {
		margin: 0 0 var(--space-2);
		font-weight: 600;
	}
	/* At most 60 percent of the window's height as the shell measured it with no keyboard showing,
	   so the caption and Share stay within reach (see the photo page). */
	.live,
	.preview {
		display: block;
		max-inline-size: 100%;
		max-block-size: calc(var(--window-height, 100dvh) * 0.6);
		margin: 0 0 var(--space-3);
		border-radius: var(--radius-sm);
		background: #000;
		object-fit: contain;
	}
	/* The camera's box keeps one shape from the click on, so the picture arriving moves nothing. */
	.live-box {
		position: relative;
	}
	.live {
		inline-size: 100%;
		aspect-ratio: 3 / 4;
	}
	.switch {
		position: absolute;
		inset-block-start: var(--space-2);
		inset-inline-end: var(--space-2);
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--scrim);
		color: var(--on-scrim);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	.warn {
		position: absolute;
		inset-inline: var(--space-2);
		inset-block-end: var(--space-2);
		margin: 0;
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--scrim);
		color: var(--on-scrim);
		font-size: var(--text-sm);
	}
	.pick {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
		margin: var(--space-3) 0 0;
	}
	.pick input:focus-visible + label {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	.pick input:disabled + label {
		opacity: 0.55;
		cursor: not-allowed;
	}
	.timer {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-variant-numeric: tabular-nums;
	}
	.dot {
		inline-size: 10px;
		block-size: 10px;
		border-radius: 50%;
		background: var(--accent);
	}
	.usage {
		min-block-size: 3em;
		min-block-size: 2lh;
	}
	textarea {
		inline-size: 100%;
		min-block-size: calc(var(--touch) * 2);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		resize: vertical;
	}
	textarea[aria-invalid='true'] {
		border-color: var(--accent);
		border-width: 2px;
	}
	.over {
		color: var(--accent);
		font-weight: 600;
	}
	:global(:root.short-screen) .capture textarea {
		min-block-size: var(--touch);
		block-size: calc(2lh + 2 * var(--space-2) + 2px);
	}
</style>
