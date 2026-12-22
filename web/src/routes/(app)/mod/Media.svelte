<script lang="ts">
	import type { MediaView } from '#lib/api/types.ts';
	import { MOD_TEXT } from '#lib/mod/sentences.ts';

	// The files of reported content. Nothing loads, and nothing plays, until the moderator taps
	// Show: no image, no video element exists before that, and a video never autoplays. The box has
	// the shape of the file from the start, so showing it moves nothing.
	let { media }: { media: MediaView[] } = $props();
	let shown = $state(false);
	let failed = $state(false);
	const uid = $props.id();

	// Only a file this server serves: its own /m/ path.
	const own = (url: string | undefined | null): string | null =>
		typeof url === 'string' && url.startsWith('/m/') ? url : null;

	const largest = (m: MediaView): string | null =>
		own([...m.renditions].sort((a, b) => b.width - a.width)[0]?.url);
	const ratio = (m: MediaView): string =>
		m.width && m.height ? `${m.width} / ${m.height}` : '4 / 3';
</script>

{#if media.length > 0}
	<div class="media">
		<button
			type="button"
			aria-expanded={shown}
			aria-controls="{uid}-files"
			onclick={() => {
				shown = !shown;
				failed = false;
			}}
		>
			{shown ? MOD_TEXT.hideMedia : MOD_TEXT.showMedia}
		</button>
		<div id="{uid}-files" class="files">
			{#each media as m (m.id)}
				<div class="box" style:aspect-ratio={ratio(m)}>
					{#if !shown}
						<span class="idle">{MOD_TEXT.mediaHidden}</span>
					{:else if m.kind === 'image' && largest(m)}
						<img
							src={largest(m)}
							alt=""
							width={m.width ?? undefined}
							height={m.height ?? undefined}
							decoding="async"
							onerror={() => (failed = true)}
						/>
					{:else if m.kind === 'video' && largest(m)}
						<!-- Reported content has no captions to offer; it is shown to be judged. -->
						<!-- svelte-ignore a11y_media_has_caption -->
						<video
							controls
							playsinline
							preload="none"
							poster={own(m.poster?.url) ?? undefined}
							src={largest(m)}
							onerror={() => (failed = true)}
						></video>
					{:else}
						<span class="idle">{MOD_TEXT.noMedia}</span>
					{/if}
				</div>
			{/each}
		</div>
		<p class="hint" role="alert">{shown && failed ? MOD_TEXT.mediaFailed : ''}</p>
	</div>
{/if}

<style>
	.media {
		margin-block: var(--space-3);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: 7rem;
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
		touch-action: manipulation;
	}
	.hint {
		margin: var(--space-2) 0;
		min-block-size: 1.5em;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.files {
		display: grid;
		gap: var(--space-2);
	}
	.box {
		display: grid;
		place-items: center;
		inline-size: 100%;
		max-block-size: 60dvh;
		overflow: hidden;
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--placeholder);
	}
	.idle {
		padding: var(--space-3);
		color: var(--text-muted);
		font-size: var(--text-sm);
		text-align: center;
	}
	img,
	video {
		inline-size: 100%;
		block-size: 100%;
		object-fit: contain;
	}
</style>
