<script lang="ts">
	import {
		MODE_LABEL,
		TERMS_FEED_HREF,
		modeOptions,
		type Mode,
		type Surface
	} from '#lib/feed/modes.ts';
	import NavIcon from './NavIcon.svelte';

	// The feed mode switch, on the feed itself (PRD R26): two segments, a radio each, so the arrow
	// keys move between them and a screen reader says which is on. Where ranked is not offered (a
	// minor, or ranked off on the server) the one mode is shown as text: no ranked option or label.
	// A press on the mode already shown is passed on too, so it can still be saved after the server
	// fell back to it. The link leads to the terms, which say what each mode uses and records
	// (R29). A notice (a refused mode, a choice not saved) sits fixed above the bottom of the
	// screen, so neither its arrival nor its going moves the feed.
	type Notice = { text: string; detail?: string; retry?: boolean };
	type Props = {
		surface: Surface;
		mode: Mode;
		// Whether ranked is offered.
		ranked: boolean;
		onchoose: (mode: Mode) => void;
		notice?: Notice | null;
		onretry?: () => void;
		ondismiss?: () => void;
		// 'tabs' draws the choice as two text tabs over a picture (the reels overlay).
		variant?: 'pill' | 'tabs';
	};

	let {
		surface,
		mode,
		ranked,
		onchoose,
		notice = null,
		onretry,
		ondismiss,
		variant = 'pill'
	}: Props = $props();

	const uid = $props.id();
	const options = $derived(modeOptions(surface, ranked));
</script>

<div class="modes" class:tabs={variant === 'tabs'}>
	{#if options.length > 1}
		<fieldset>
			<legend class="visually-hidden">{surface === 'home' ? 'Feed order' : 'Reels order'}</legend>
			{#each options as option (option)}
				<label class="seg">
					<input
						type="radio"
						name="{uid}-mode"
						value={option}
						checked={option === mode}
						onclick={() => onchoose(option)}
					/>
					<span>{MODE_LABEL[option]}</span>
				</label>
			{/each}
		</fieldset>
	{:else}
		<p class="only">{MODE_LABEL[options[0]]}</p>
	{/if}
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the terms page is a fixed path of the app, which has no base path -->
	<a class="how" href={TERMS_FEED_HREF}>
		<NavIcon name="info" size={20} />
		<span class="visually-hidden">How feeds work</span>
	</a>
</div>

{#if notice}
	<div class="notice" role="alert">
		<p>
			{notice.text}
			{#if notice.detail}<span class="detail">{notice.detail}</span>{/if}
		</p>
		<div class="acts">
			{#if notice.retry}<button type="button" onclick={() => onretry?.()}>Try again</button>{/if}
			<button type="button" onclick={() => ondismiss?.()}>Close</button>
		</div>
	</div>
{/if}

<style>
	/* A slim row: the control is 32 px tall and its hit area, the segments' inputs, runs 44 px; the
	   row keeps the touch height in every state, so a label change moves nothing. */
	.modes {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2) var(--space-3);
		min-block-size: var(--touch);
		padding: 0 var(--gutter);
	}
	/* From 768 px the information icon sits 8 px after the control, not at the far edge. */
	@media (min-width: 768px) {
		.modes:not(.tabs) {
			justify-content: flex-start;
			gap: var(--space-2);
		}
	}
	fieldset {
		display: inline-flex;
		flex: none;
		min-inline-size: 0;
		margin: 0;
		padding: 2px;
		border: 0;
		border-radius: 999px;
		background: var(--placeholder);
	}
	.seg {
		position: relative;
		display: inline-flex;
	}
	.seg input {
		position: absolute;
		inset-block-start: -8px;
		inset-inline-start: 0;
		inline-size: 100%;
		block-size: calc(100% + 16px);
		margin: 0;
		opacity: 0;
		cursor: pointer;
	}
	.seg span {
		display: inline-flex;
		align-items: center;
		min-block-size: 28px;
		padding: 0 var(--space-3);
		border-radius: 999px;
		color: var(--text-muted);
		font-size: var(--text-chrome);
		font-weight: 600;
		line-height: var(--leading-chrome);
		white-space: nowrap;
	}
	.seg input:checked + span {
		background: var(--text);
		color: var(--bg);
	}
	.seg input:focus-visible + span {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	.only {
		display: inline-flex;
		align-items: center;
		min-block-size: 32px;
		margin: 0;
		font-size: var(--text-chrome);
		font-weight: 600;
	}
	.how {
		display: inline-grid;
		place-items: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		margin-inline-end: calc(-1 * var(--space-3));
		color: var(--text-muted);
	}
	/* Two text tabs over a picture: the current one in the on scrim colour, the other fainter. */
	.tabs fieldset {
		gap: var(--space-1);
		padding: 0;
		background: none;
	}
	.tabs .seg span {
		padding: 0 var(--space-3);
		background: none;
		color: rgb(255 255 255 / 0.6);
		font-size: 1rem;
		font-weight: 700;
		text-shadow: 0 1px 2px rgb(0 0 0 / 0.4);
	}
	.tabs .seg input:checked + span {
		background: none;
		color: var(--on-scrim);
	}
	.tabs .only,
	.tabs .how {
		color: var(--on-scrim);
		text-shadow: 0 1px 2px rgb(0 0 0 / 0.4);
	}
	/* The info icon stays inside its own slot, and on the narrowest phones the tabs take less room, so
	   the choice, the icon, the camera and the sound control each keep 44 px of the reels band. */
	.tabs .how {
		margin-inline-end: 0;
	}
	@media (max-width: 359.98px) {
		.tabs .seg span {
			padding: 0 var(--space-2);
		}
	}
	.notice {
		position: fixed;
		inset-inline: var(--gutter);
		inset-block-end: calc(max(var(--bar-stuck), env(safe-area-inset-bottom)) + var(--space-3));
		z-index: 20;
		max-inline-size: var(--column);
		margin-inline: auto;
		padding: var(--space-3) var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
		color: var(--text);
		box-shadow: 0 4px 16px rgb(0 0 0 / 0.2);
	}
	.notice p {
		margin: 0 0 var(--space-2);
	}
	.detail {
		display: block;
		color: var(--text-muted);
	}
	.acts {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--space-2);
	}
	button {
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
</style>
