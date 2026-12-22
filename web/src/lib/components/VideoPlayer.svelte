<script lang="ts">
	import { onDestroy, onMount, untrack } from 'svelte';
	import type { MediaView } from '#lib/api/types.ts';
	import { PlayerControl } from '#lib/player/control.svelte.ts';
	import { PlaybackUnsupported, attachHls, mediaUrl as httpUrl } from '#lib/player/hls.ts';
	import { startsByItself } from '#lib/player/lifecycle.ts';

	// A ready video: its poster with a Play button until the stream is wanted, then the browser's
	// own controls (or, where the parent draws its own, none), which a keyboard and a screen reader
	// can operate. The stream is attached only when it is to play and released when the video
	// leaves the parent's window (`hold`) or, in the feed, scrolls a screen away: it is back on its
	// poster, so a long scroll never keeps more than a few streams.
	//
	// It plays by itself only while wanted and never with reduced motion asked for, muted unless the
	// reader turned the sound on this session (sound.ts), and muted after all when the browser
	// refuses sound; when the browser refuses to play at all, it is back on its poster and Play
	// button. The player never changes muted after the reader did. A failure says so in
	// words with Try again, and never tries again by itself; a long wait for data says so too.

	type Props = {
		media: MediaView;
		// The accessible name, such as "Video" or "Reel by ana".
		label: string;
		// Reels start at the 480 rung, everything else at 360 (DESIGN 4.9.4).
		surface?: 'feed' | 'reels';
		// Set by reels and stories: whether this video is the one on screen. Left out in the feed.
		active?: boolean;
		// Set by reels and stories: whether this video may keep a player attached.
		hold?: boolean;
		// Set by reels: false for a neighbouring reel, out of view. Left out where it is on screen.
		shown?: boolean;
		// False where the parent draws its own controls (stories).
		controls?: boolean;
		// Set where the parent owns the sound control (stories).
		muted?: boolean;
		loop?: boolean;
		onended?: () => void;
		// Told when the browser refused sound and the video started muted after all.
		onsoundrefused?: () => void;
		// Told when the browser refused to play it at all: it is back on its poster and Play button.
		onrefused?: () => void;
		// Told when the reader starts it with that Play button.
		onstarted?: () => void;
		// Told when it has failed and says so.
		onfailed?: () => void;
	};

	let {
		media,
		label,
		surface = 'feed',
		active,
		hold,
		shown,
		controls = true,
		muted,
		loop = false,
		onended,
		onsoundrefused,
		onrefused,
		onstarted,
		onfailed
	}: Props = $props();

	let video: HTMLVideoElement | undefined = $state();
	let box: HTMLElement | undefined;
	let visible = $state(false);
	let near = $state(true);
	// Read before the first run of the play effect, so a reader who asked for reduced motion never
	// sees a video start by itself, not even once.
	const REDUCED = '(prefers-reduced-motion: reduce)';
	let reduced = $state(typeof matchMedia === 'function' && matchMedia(REDUCED).matches);

	const poster = $derived(httpUrl(media.poster?.url) ?? undefined);
	const wanted = $derived(active ?? visible);
	const kept = $derived(hold ?? near);

	const control: PlayerControl = new PlayerControl({
		video: () => video,
		url: () => httpUrl(media.hls),
		attach: (v, url) => attachHls(v as HTMLVideoElement, url),
		unsupported: (e) => e instanceof PlaybackUnsupported,
		pinned,
		startsNow: () => startsByItself(control.phase, wanted && kept, reduced && !control.started),
		muted: () => muted,
		onsoundrefused: () => onsoundrefused?.(),
		onrefused: () => onrefused?.(),
		onfailed: () => onfailed?.()
	});

	// Follows only whether it is wanted, kept and the motion setting: a run of its own must not
	// mute a video the reader turned the sound on for. Once the reader has started this video,
	// reduced motion no longer holds it back: a pause and resume by the parent then works as the
	// reader expects.
	$effect(() => {
		const go = startsByItself(
			untrack(() => control.phase),
			wanted && kept,
			reduced && !control.started
		);
		const stop = !wanted;
		const letGo = !kept;
		untrack(() => {
			if (letGo) control.release();
			else if (go) void control.play(true);
			else if (stop) control.pause();
		});
	});

	// Where the parent owns the sound, its choice is applied as it changes.
	$effect(() => {
		const m = muted;
		if (m !== undefined) untrack(() => control.setMuted(m));
	});

	onMount(() => {
		const motion = matchMedia(REDUCED);
		reduced = motion.matches;
		const onMotion = () => (reduced = motion.matches);
		motion.addEventListener('change', onMotion);
		if (active !== undefined || !box) return () => motion.removeEventListener('change', onMotion);
		// In the feed: playing while at least 60 percent of it is in view, and released once it is
		// more than a screen away.
		const seen = new IntersectionObserver(
			(entries) => {
				for (const e of entries) visible = e.intersectionRatio >= 0.6;
			},
			{ threshold: [0, 0.6] }
		);
		const around = new IntersectionObserver(
			(entries) => {
				for (const e of entries) near = e.isIntersecting;
			},
			{ rootMargin: '100% 0px' }
		);
		seen.observe(box);
		around.observe(box);
		return () => {
			seen.disconnect();
			around.disconnect();
			motion.removeEventListener('change', onMotion);
		};
	});

	// In picture in picture or full screen, the video stays the reader's until it leaves it.
	function pinned(): boolean {
		if (!video) return false;
		return (
			document.pictureInPictureElement === video || !!document.fullscreenElement?.contains(video)
		);
	}

	function leftPinned(): void {
		if (!pinned()) control.unpinned({ kept, wanted });
	}

	// Svelte has no attribute for this event, so it is listened to on each new element.
	$effect(() => {
		const v = video;
		if (!v) return;
		v.addEventListener('leavepictureinpicture', leftPinned);
		return () => v.removeEventListener('leavepictureinpicture', leftPinned);
	});

	onDestroy(() => control.destroy());
</script>

<svelte:document onfullscreenchange={leftPinned} />

<div class="player" bind:this={box}>
	{#key control.element}
		<video
			bind:this={video}
			data-surface={surface}
			aria-label={label}
			{poster}
			{loop}
			muted
			playsinline
			preload="none"
			controls={controls && control.phase === 'playing'}
			onended={() => onended?.()}
			onerror={() => control.errored()}
			onwaiting={() => control.waiting()}
			onstalled={() => control.waiting()}
			onvolumechange={() => control.volumeChanged()}
		></video>
	{/key}
	<!-- A neighbouring reel, out of view, offers no Play: its button would be a target and a tab
	     stop nobody sees. A stopped story is on screen and keeps it. -->
	{#if (control.phase === 'poster' || control.phase === 'attaching') && shown !== false}
		<button
			class="play"
			type="button"
			aria-label="Play {label}"
			aria-busy={control.phase === 'attaching' ? 'true' : undefined}
			onclick={() => {
				void control.play(false);
				onstarted?.();
			}}
		>
			<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M8 5v14l11-7z" /></svg>
		</button>
	{:else if control.phase === 'unsupported'}
		<p class="note" role="status">This browser cannot play this video.</p>
	{:else if control.phase === 'failed'}
		<div class="note" role="alert">
			<p>The video could not be played.</p>
			<button type="button" onclick={() => control.retry()}>Try again</button>
		</div>
	{:else if control.stalled}
		<div class="note" role="status">
			<p>The video is still loading. The connection may be slow.</p>
			<button type="button" onclick={() => control.retry()}>Try again</button>
		</div>
	{/if}
</div>

<style>
	.player {
		position: relative;
		width: 100%;
		height: 100%;
		background: #000;
	}
	video {
		display: block;
		width: 100%;
		height: 100%;
		object-fit: contain;
	}
	.play {
		position: absolute;
		inset: 0;
		margin: auto;
		display: grid;
		place-items: center;
		width: 64px;
		height: 64px;
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: var(--scrim);
		color: var(--on-scrim);
		cursor: pointer;
	}
	.play svg {
		width: 32px;
		height: 32px;
		fill: currentColor;
	}
	.note {
		position: absolute;
		inset-inline: var(--space-3);
		inset-block-start: var(--space-3);
		margin: 0;
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--scrim);
		color: var(--on-scrim);
		text-align: center;
	}
	.note p {
		margin: 0 0 var(--space-2);
	}
	.note button {
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--on-scrim);
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--on-scrim);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
</style>
