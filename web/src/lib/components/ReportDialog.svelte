<script lang="ts">
	import { onDestroy, onMount, tick, untrack } from 'svelte';
	import { armUnlock } from '#lib/auth/errors.ts';
	import { CATEGORIES, isCategory } from '#lib/safety/categories.ts';
	import { ReportControl, signInHref, type ReportTarget } from '#lib/safety/report.ts';
	import { REPORT_TEXT, reportTitle } from '#lib/safety/sentences.ts';
	import { EXPLANATION_MAX, counter } from '#lib/safety/text.ts';

	// The report of a post, a comment, a profile or a message (PRD R41). A modal dialog in the
	// top layer: the browser traps focus inside it, closes it on Escape and gives focus back to
	// the control that opened it (the opener also does, see ReportButton). It sits at the top of
	// the screen, so the on screen keyboard never covers it, and it scrolls inside when the room
	// is short. A refusal changes the sentence and never the typed text; after a 429 the send
	// button waits out the time the server asked for.
	type Props = {
		target: ReportTarget;
		noun: 'post' | 'comment' | 'profile' | 'note' | 'message' | 'instant';
		onclose: () => void;
	};

	let { target, noun, onclose }: Props = $props();

	let dialog: HTMLDialogElement | undefined = $state();
	let closeButton: HTMLButtonElement | undefined = $state();
	let category = $state('');
	let explanation = $state('');
	let phase = $state<'editing' | 'sending' | 'sent'>('editing');
	let error = $state('');
	let signedOut = $state(false);
	let errors = $state<{ category?: string; explanation?: string }>({});
	let held = $state(false);
	let cancelHold = () => {};

	const control = new ReportControl(
		untrack(() => target),
		undefined,
		() => {
			phase = control.phase;
			error = control.error;
			signedOut = control.signedOut;
			errors = { ...control.errors };
			if (control.waiting()) {
				held = true;
				cancelHold();
				cancelHold = armUnlock(control.holdMs(), () => {
					held = false;
					control.clearError();
				});
			}
			if (control.phase === 'sent') void tick().then(() => closeButton?.focus());
		}
	);

	onMount(() => dialog?.showModal());
	onDestroy(() => cancelHold());

	function submit(event: SubmitEvent): void {
		event.preventDefault();
		control.category = isCategory(category) ? category : null;
		control.explanation = explanation;
		void control.submit();
	}

	const uid = $props.id();
	const illegal = CATEGORIES.filter((c) => c.illegal);
	const terms = CATEGORIES.filter((c) => !c.illegal);
</script>

<dialog class="report" aria-labelledby="{uid}-title" bind:this={dialog} onclose={() => onclose()}>
	<h2 id="{uid}-title">{reportTitle(noun)}</h2>
	{#if phase === 'sent'}
		<p role="status">{REPORT_TEXT.sent}</p>
		<div class="acts">
			<button type="button" bind:this={closeButton} onclick={() => dialog?.close()}>
				{REPORT_TEXT.close}
			</button>
		</div>
	{:else}
		<p>{REPORT_TEXT.intro}</p>
		<p class="hint">{REPORT_TEXT.anonymous}</p>
		<div class="alert" role="alert">
			{#if error}<p>{error}</p>{/if}
			{#if signedOut}
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, with the page to return to -->
				<p><a href={signInHref(location.pathname, location.search)}>Sign in</a></p>
			{/if}
		</div>
		<form novalidate onsubmit={submit}>
			<div class="field">
				<label for="{uid}-reason">{REPORT_TEXT.reason}</label>
				<select
					id="{uid}-reason"
					bind:value={category}
					aria-invalid={errors.category ? 'true' : undefined}
					aria-describedby={errors.category ? `${uid}-reason-error` : undefined}
					onchange={() => (errors = { ...errors, category: undefined })}
				>
					<option value="">{REPORT_TEXT.choose}</option>
					<optgroup label={REPORT_TEXT.illegalGroup}>
						{#each illegal as c (c.value)}<option value={c.value}>{c.label}</option>{/each}
					</optgroup>
					<optgroup label={REPORT_TEXT.termsGroup}>
						{#each terms as c (c.value)}<option value={c.value}>{c.label}</option>{/each}
					</optgroup>
				</select>
				{#if errors.category}<p class="error" id="{uid}-reason-error">{errors.category}</p>{/if}
			</div>
			<div class="field">
				<label for="{uid}-more">{REPORT_TEXT.explanation}</label>
				<textarea
					id="{uid}-more"
					rows="4"
					dir="auto"
					autocapitalize="sentences"
					enterkeyhint="enter"
					aria-invalid={errors.explanation ? 'true' : undefined}
					aria-describedby={errors.explanation ? `${uid}-more-error ${uid}-count` : `${uid}-count`}
					bind:value={explanation}
					oninput={() => (errors = { ...errors, explanation: undefined })}></textarea>
				<p class="hint count" id="{uid}-count">{counter(explanation, EXPLANATION_MAX)}</p>
				{#if errors.explanation}<p class="error" id="{uid}-more-error">{errors.explanation}</p>{/if}
			</div>
			<div class="acts">
				<button type="button" class="plain" onclick={() => dialog?.close()}>
					{REPORT_TEXT.cancel}
				</button>
				<button type="submit" disabled={phase === 'sending' || held}>
					{phase === 'sending' ? REPORT_TEXT.sending : REPORT_TEXT.send}
				</button>
			</div>
		</form>
	{/if}
</dialog>

<style>
	.report {
		inline-size: min(100% - 2 * var(--gutter), var(--column));
		max-block-size: calc(100dvh - 2 * var(--space-4));
		margin: max(var(--space-4), env(safe-area-inset-top)) auto auto;
		padding: var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
		color: var(--text);
		overflow-y: auto;
		overscroll-behavior: contain;
	}
	.report::backdrop {
		background: var(--scrim);
	}
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	p {
		margin: 0 0 var(--space-3);
		overflow-wrap: anywhere;
	}
	.hint {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.alert:empty {
		display: none;
	}
	.alert p {
		padding: var(--space-3);
		border: 1px solid var(--accent);
		border-radius: var(--radius-sm);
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
	select,
	textarea {
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--bg);
		color: var(--text);
		font: inherit;
	}
	textarea {
		min-block-size: calc(var(--touch) * 2);
		resize: vertical;
	}
	[aria-invalid='true'] {
		border-color: var(--accent);
		border-width: 2px;
	}
	.field p {
		margin: 0;
	}
	.count {
		font-variant-numeric: tabular-nums;
	}
	.error {
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	.acts {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--space-2);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: 7rem;
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--bg);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button.plain {
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
	}
	button:disabled {
		opacity: 0.55;
		cursor: not-allowed;
	}
</style>
