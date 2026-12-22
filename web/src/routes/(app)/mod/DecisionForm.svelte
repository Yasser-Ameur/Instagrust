<script lang="ts">
	import { onDestroy, tick, untrack } from 'svelte';
	import { resolve } from '$app/paths';
	import type { Id } from '#lib/api/types.ts';
	import { refreshMe } from '#lib/auth/session.svelte.ts';
	import {
		ActionControl,
		FACTS_MAX,
		REFERENCE_MAX,
		canBlock,
		canPreserve,
		decisionsFor,
		emptyFields,
		groundFor,
		subjectOf,
		whatOf,
		type Fields,
		type Problems
	} from '#lib/mod/action.ts';
	import type { ActionBody, Decision, ModItem } from '#lib/mod/api.ts';
	import type { RefusalKind } from '#lib/mod/messages.ts';
	import {
		MOD_TEXT,
		alsoSettle,
		confirmLabel,
		counted,
		settlesCount,
		sureSuspend,
		sureTitle
	} from '#lib/mod/sentences.ts';
	import { QUIET_MS } from '#lib/mod/guard.ts';
	import Preview from './Preview.svelte';

	// The decision on one report. The fields keep what was typed through every step and every
	// failure. Reference and facts are required, with the server's limits as counters. The check
	// shows the statement the owner will receive, built from the same fields; removing and
	// suspending ask once more, naming what they act on. A refusal is one sentence in a live region
	// whose room is kept free, so nothing moves when it arrives.
	type Props = {
		item: ModItem;
		// The content is gone (the server said so, or the queue holds no content for it).
		gone?: boolean;
		// The open reports about this content, this one first.
		ids: Id[];
		ondecided: (ids: Id[]) => void;
		ondone: (ids: Id[]) => void;
		// The row of the queue says the report was decided: the form stays, and sends nothing.
		settled?: boolean;
	};
	let { item, gone = false, ids, ondecided, ondone, settled = false }: Props = $props();
	const GROUNDS = ['illegal_content', 'terms'] as const;

	const subject = untrack(() => subjectOf(item));
	let fields: Fields = $state(emptyFields(groundFor(untrack(() => item.report.category))));
	let stage = $state<'form' | 'preview' | 'sure' | 'sending' | 'done'>('form');
	let problems: Problems = $state({});
	let error = $state('');
	let kind: RefusalKind | null = $state(null);
	let sawGone = $state(false);
	let body = $state(null) as ActionBody | null;
	let locked = $state(false);
	let sureHeld = $state(false);
	let dialog: HTMLDialogElement | undefined = $state();
	let title: HTMLElement | undefined = $state();
	let reviewButton: HTMLButtonElement | undefined = $state();
	let timer: ReturnType<typeof setTimeout> | undefined;
	let sureTimer: ReturnType<typeof setTimeout> | undefined;
	const uid = $props.id();

	const control = new ActionControl(
		subject,
		() => ids,
		undefined,
		() => {
			stage = control.stage;
			problems = { ...control.problems };
			error = control.error;
			kind = control.kind;
			sawGone = control.gone;
			body = control.body;
			locked = control.locked();
			sureHeld = control.confirmHoldMs() > 0;
			clearTimeout(timer);
			clearTimeout(sureTimer);
			if (sureHeld)
				sureTimer = setTimeout(
					() => (sureHeld = control.confirmHoldMs() > 0),
					control.confirmHoldMs() + 20
				);
			const wait = control.holdMs();
			if (wait > 0 && wait !== Infinity) {
				timer = setTimeout(() => {
					locked = control.locked();
					if (wait > QUIET_MS) error = '';
				}, wait + 20);
			}
			if (control.stage === 'done' && control.body) ondone(control.body.report_ids);
		},
		(ids) => ondecided(ids),
		undefined,
		() =>
			refreshMe().then(
				(m) => m?.role,
				() => undefined
			)
	);

	onDestroy(() => {
		clearTimeout(timer);
		clearTimeout(sureTimer);
	});

	const options = $derived(decisionsFor(subject.type, gone || sawGone));
	const closedOnly = $derived(options.length === 1);
	const others = $derived(Math.max(0, ids.length - 1));
	const stages = ['preview', 'sure', 'sending'];

	// The check and the second confirmation are one modal dialog: the browser keeps focus inside,
	// Escape goes back, and focus returns to the button that opened it.
	$effect(() => {
		const wanted = stages.includes(stage);
		if (!dialog) return;
		if (wanted && !dialog.open) {
			dialog.showModal();
			void tick().then(() => title?.focus());
		} else if (!wanted && dialog.open) dialog.close();
	});

	$effect(() => {
		if (stage === 'sure') void tick().then(() => title?.focus());
	});

	function review(event: SubmitEvent): void {
		event.preventDefault();
		if (locked || settled) return;
		control.review($state.snapshot(fields));
		if (control.stage === 'form') void tick().then(focusFirstProblem);
	}

	function focusFirstProblem(): void {
		const first = (['decision', 'ground', 'reference', 'facts'] as const).find((k) => problems[k]);
		if (first) document.getElementById(`${uid}-${first}`)?.focus();
	}

	function closeAsGone(): void {
		fields.decision = 'close_gone';
		fields.preserve = false;
		fields.blockReupload = false;
		void tick().then(() => document.getElementById(`${uid}-d-close_gone`)?.focus());
	}

	function pick(d: Decision): void {
		fields.decision = d;
		if (!canPreserve(subject.type, d)) fields.preserve = false;
		if (!canBlock(subject.type, d)) fields.blockReupload = false;
	}

	const sureWords = $derived(
		body?.action === 'remove'
			? sureTitle(subject.name)
			: body?.action === 'suspend_user'
				? sureSuspend(subject.account ?? subject.name, subject.because ?? null)
				: ''
	);
</script>

{#if stage === 'done'}
	<section class="done" aria-labelledby="{uid}-done">
		<h2 id="{uid}-done" tabindex="-1">{MOD_TEXT.done}</h2>
		<p>{control.done?.statement_id ? MOD_TEXT.doneStatement : MOD_TEXT.noStatement}</p>
		<a class="button" href={resolve('/(app)/mod')}>{MOD_TEXT.back}</a>
	</section>
{:else}
	<form novalidate onsubmit={review} aria-labelledby="{uid}-title">
		<h2 id="{uid}-title">{MOD_TEXT.decide}</h2>
		<fieldset disabled={settled}>
			<legend id="{uid}-decision">{MOD_TEXT.decision}</legend>
			{#if closedOnly && subject.type === 'unknown'}
				<p class="hint">{MOD_TEXT.justDismiss}</p>
			{/if}
			{#each options as d (d)}
				<label class="choice">
					<input
						type="radio"
						name="{uid}-decision"
						id="{uid}-d-{d}"
						value={d}
						checked={fields.decision === d}
						aria-describedby="{uid}-h-{d}"
						onchange={() => pick(d)}
					/>
					<span>
						<span class="name">{MOD_TEXT[d]}</span>
						<span class="hint" id="{uid}-h-{d}">{MOD_TEXT[`${d}Hint`]}</span>
					</span>
				</label>
			{/each}
			{#if problems.decision}<p class="error" id="{uid}-decision-error">{problems.decision}</p>{/if}

			<legend id="{uid}-ground-legend" class="second">{MOD_TEXT.ground}</legend>
			{#each GROUNDS as g (g)}
				<label class="choice">
					<input
						type="radio"
						name="{uid}-ground"
						id="{uid}-g-{g}"
						value={g}
						checked={fields.ground === g}
						onchange={() => (fields.ground = g)}
					/>
					<span class="name">{MOD_TEXT[g]}</span>
				</label>
			{/each}
			{#if problems.ground}<p class="error">{problems.ground}</p>{/if}

			<div class="field">
				<label for="{uid}-reference">{MOD_TEXT.reference}</label>
				<textarea
					id="{uid}-reference"
					rows="2"
					autocomplete="off"
					autocapitalize="sentences"
					enterkeyhint="next"
					aria-required="true"
					aria-invalid={problems.reference ? 'true' : undefined}
					aria-describedby="{uid}-reference-hint {uid}-reference-count{problems.reference
						? ` ${uid}-reference-error`
						: ''}"
					bind:value={fields.reference}
					oninput={() => (problems = { ...problems, reference: undefined })}></textarea>
				<p class="hint" id="{uid}-reference-hint">{MOD_TEXT.referenceHint}</p>
				<p class="hint count" id="{uid}-reference-count">
					{counted(fields.reference, REFERENCE_MAX)}
				</p>
				{#if problems.reference}<p class="error" id="{uid}-reference-error">
						{problems.reference}
					</p>{/if}
			</div>
			<div class="field">
				<label for="{uid}-facts">{MOD_TEXT.facts}</label>
				<textarea
					id="{uid}-facts"
					rows="5"
					autocomplete="off"
					autocapitalize="sentences"
					enterkeyhint="enter"
					aria-required="true"
					aria-invalid={problems.facts ? 'true' : undefined}
					aria-describedby="{uid}-facts-hint {uid}-facts-count{problems.facts
						? ` ${uid}-facts-error`
						: ''}"
					bind:value={fields.facts}
					oninput={() => (problems = { ...problems, facts: undefined })}></textarea>
				<p class="hint" id="{uid}-facts-hint">{MOD_TEXT.factsHint}</p>
				<p class="hint count" id="{uid}-facts-count">{counted(fields.facts, FACTS_MAX)}</p>
				{#if problems.facts}<p class="error" id="{uid}-facts-error">{problems.facts}</p>{/if}
			</div>

			{#if canPreserve(subject.type, fields.decision)}
				<label class="choice">
					<input type="checkbox" bind:checked={fields.preserve} aria-describedby="{uid}-preserve" />
					<span>
						<span class="name">{MOD_TEXT.preserve}</span>
						<span class="hint" id="{uid}-preserve">{MOD_TEXT.preserveHint}</span>
					</span>
				</label>
			{/if}
			{#if canBlock(subject.type, fields.decision)}
				<label class="choice">
					<input type="checkbox" bind:checked={fields.blockReupload} />
					<span class="name">{MOD_TEXT.block}</span>
				</label>
			{/if}
			{#if others > 0}
				<label class="choice">
					<input type="checkbox" bind:checked={fields.withOthers} />
					<span class="name">{alsoSettle(others)}</span>
				</label>
			{/if}
		</fieldset>
		<p class="hint">{settlesCount(fields.withOthers ? ids.length : 1)}</p>

		<div class="live" role="alert">
			{#if error}<p class="error">{error}</p>{/if}
			{#if kind === 'gone' && fields.decision !== 'close_gone'}
				<button type="button" class="plain" onclick={closeAsGone}>{MOD_TEXT.close_gone}</button>
			{/if}
		</div>
		<button
			type="submit"
			bind:this={reviewButton}
			aria-disabled={locked || settled ? 'true' : undefined}
		>
			{MOD_TEXT.review}
		</button>
	</form>

	<dialog
		bind:this={dialog}
		aria-labelledby="{uid}-dialog-title"
		oncancel={(e) => {
			e.preventDefault();
			if (stage !== 'sending') control.back();
		}}
	>
		<h2 id="{uid}-dialog-title" tabindex="-1" bind:this={title}>
			{stage === 'sure' ? MOD_TEXT.sure : MOD_TEXT.previewTitle}
		</h2>
		{#if stage === 'sure'}
			<p>{sureWords}</p>
		{:else if body}
			<Preview {body} what={whatOf(body.action, subject)} />
		{/if}
		<div class="live" role="alert">
			{#if stage === 'sending'}<p class="hint">{MOD_TEXT.sending}</p>{/if}
		</div>
		<div class="acts">
			<button
				type="button"
				class="plain"
				aria-disabled={stage === 'sending' ? 'true' : undefined}
				onclick={() => stage !== 'sending' && control.back()}
			>
				{MOD_TEXT.cancel}
			</button>
			{#if stage === 'sure' && body && (body.action === 'remove' || body.action === 'suspend_user')}
				<button
					type="button"
					class="danger"
					aria-disabled={locked || sureHeld ? 'true' : undefined}
					onclick={() => !locked && !sureHeld && void control.confirm()}
				>
					{confirmLabel(body.action)}
				</button>
			{:else}
				<button
					type="button"
					aria-disabled={locked || stage === 'sending' ? 'true' : undefined}
					onclick={() => !locked && void control.proceed()}
				>
					{control.needsSecond ? MOD_TEXT.continue : MOD_TEXT.send}
				</button>
			{/if}
		</div>
	</dialog>
{/if}

<style>
	form {
		margin-block-start: var(--space-5);
	}
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	h2:focus {
		outline: none;
	}
	fieldset {
		min-inline-size: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}
	legend {
		padding: 0;
		font-weight: 600;
	}
	.second {
		margin-block-start: var(--space-3);
	}
	.choice {
		display: flex;
		align-items: flex-start;
		gap: var(--space-3);
		min-block-size: var(--touch);
		margin-block: var(--space-2);
		padding: var(--space-2) 0;
		cursor: pointer;
	}
	.choice input {
		flex: none;
		inline-size: 24px;
		block-size: 24px;
		margin: 0;
	}
	.choice .name {
		display: block;
		font-weight: 600;
		overflow-wrap: anywhere;
	}
	.hint {
		display: block;
		margin: 0;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.count {
		font-variant-numeric: tabular-nums;
	}
	.field {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		margin-block: var(--space-3);
	}
	.field > label {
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
		font: inherit;
		font-size: max(1rem, 16px);
		resize: vertical;
	}
	[aria-invalid='true'] {
		border-color: var(--accent);
		border-width: 2px;
	}
	.error {
		margin: 0 0 var(--space-2);
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	.live {
		/* Room for three lines and a button, so a sentence arriving moves nothing below it. */
		min-block-size: 4.5em;
		margin-block: var(--space-2);
	}
	.live p {
		margin: 0 0 var(--space-2);
	}
	button,
	.button {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: 7rem;
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--bg);
		font: inherit;
		font-weight: 600;
		text-decoration: none;
		cursor: pointer;
		touch-action: manipulation;
	}
	button.plain {
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
	}
	button[aria-disabled='true'] {
		opacity: 0.55;
		cursor: not-allowed;
	}
	dialog {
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
	dialog::backdrop {
		background: var(--scrim);
	}
	.acts {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--space-2);
	}
	.done a {
		margin-block-start: var(--space-3);
	}
</style>
