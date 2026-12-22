<script lang="ts">
	import { onDestroy } from 'svelte';
	import { decodeFrame, openCamera, qrDetector, type Detector } from './scan.ts';

	// Reads a link code: with the camera when the user starts it, or typed or pasted into the field
	// that is always here. A camera that cannot start gives a sentence and leaves the field in
	// place. The camera is never started by itself, and it is stopped as soon as a code is read, when
	// the screen goes away and when the user stops it. Nothing on this screen moves.
	let {
		onscan,
		busy = false,
		label = 'Code from the other device',
		submitLabel = 'Use this code'
	}: {
		onscan: (text: string) => void;
		busy?: boolean;
		label?: string;
		submitLabel?: string;
	} = $props();

	const uid = $props.id();
	let video: HTMLVideoElement | undefined = $state();
	let camera: 'off' | 'starting' | 'on' = $state('off');
	let failure = $state('');
	let typed = $state('');
	let stream: MediaStream | null = null;
	let timer: ReturnType<typeof setTimeout> | undefined;
	let canvas: HTMLCanvasElement | null = null;
	let detector: Detector | null = null;

	function stop(): void {
		clearTimeout(timer);
		timer = undefined;
		for (const track of stream?.getTracks() ?? []) track.stop();
		stream = null;
		if (video) video.srcObject = null;
		camera = 'off';
	}

	async function look(read: typeof import('jsqr').default): Promise<void> {
		if (!video || camera !== 'on') return;
		if (video.readyState >= 2 && video.videoWidth > 0) {
			// A frame at most 640 wide is enough to read a code and cheap to scan.
			const scale = Math.min(1, 640 / video.videoWidth);
			canvas ??= document.createElement('canvas');
			canvas.width = Math.round(video.videoWidth * scale);
			canvas.height = Math.round(video.videoHeight * scale);
			const context = canvas.getContext('2d', { willReadFrequently: true });
			if (context) {
				context.drawImage(video, 0, 0, canvas.width, canvas.height);
				const frame = context.getImageData(0, 0, canvas.width, canvas.height);
				const text = await decodeFrame(frame, detector, read);
				if (text) {
					stop();
					onscan(text);
					return;
				}
			}
		}
		timer = setTimeout(() => void look(read), 200);
	}

	async function start(): Promise<void> {
		if (camera !== 'off') return;
		failure = '';
		camera = 'starting';
		const opened = await openCamera();
		if (!opened.ok) {
			failure = opened.sentence;
			camera = 'off';
			return;
		}
		stream = opened.stream;
		camera = 'on';
		if (video) {
			video.srcObject = stream;
			await video.play().catch(() => {});
		}
		detector = qrDetector();
		const { default: read } = await import('jsqr');
		void look(read);
	}

	function submit(event: SubmitEvent): void {
		event.preventDefault();
		const text = typed.trim();
		if (text === '' || busy) return;
		typed = '';
		onscan(text);
	}

	onDestroy(stop);
</script>

<div class="scan">
	{#if camera !== 'off'}
		<video bind:this={video} playsinline muted aria-label="Camera view"></video>
		<p class="status" role="status">
			{camera === 'starting'
				? 'Starting the camera.'
				: 'Looking for a code. Hold it steady in view.'}
		</p>
		<button type="button" class="plain" onclick={stop}>Stop the camera</button>
	{:else}
		<button type="button" class="plain" disabled={busy} onclick={start}>
			Scan with the camera
		</button>
	{/if}
	<p class="alert" role="alert">{failure}</p>

	<form novalidate onsubmit={submit}>
		<div class="field">
			<label for="{uid}-code">{label}</label>
			<textarea
				id="{uid}-code"
				rows="3"
				autocomplete="off"
				autocapitalize="off"
				autocorrect="off"
				spellcheck="false"
				dir="ltr"
				bind:value={typed}></textarea>
			<p class="hint">Type or paste the code if you cannot scan it.</p>
		</div>
		<button type="submit" class="go" disabled={busy || typed.trim() === ''}>{submitLabel}</button>
	</form>
</div>

<style>
	.scan {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}
	video {
		inline-size: 100%;
		max-inline-size: 28rem;
		aspect-ratio: 4 / 3;
		object-fit: cover;
		margin-inline: auto;
		border-radius: var(--radius-sm);
		background: #000;
	}
	.status,
	.hint {
		margin: 0;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.alert {
		margin: 0;
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	.alert:empty {
		display: none;
	}
	.field {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		margin-block-end: var(--space-3);
	}
	label {
		font-weight: 600;
	}
	textarea {
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		/* 16 px keeps a phone from zooming the page when the field is focused. */
		font: inherit;
		font-size: max(1rem, 16px);
		overflow-wrap: anywhere;
		resize: vertical;
	}
	button {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border-radius: var(--radius-sm);
		font: inherit;
		font-weight: 600;
		touch-action: manipulation;
		cursor: pointer;
	}
	.go {
		inline-size: 100%;
		border: 0;
		background: var(--accent);
		color: var(--bg);
	}
	.plain {
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
	}
	button:disabled {
		opacity: 0.55;
		cursor: not-allowed;
	}
</style>
