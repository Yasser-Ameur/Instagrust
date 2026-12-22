<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { PostView } from '#lib/api/types.ts';
	import type { ModReport } from '#lib/mod/api.ts';
	import { MapControl, suggestTarget, type MapStage, type MapType } from '#lib/mod/map.ts';
	import { MOD_TEXT } from '#lib/mod/sentences.ts';
	import { QUIET_MS } from '#lib/mod/guard.ts';
	import Inert from './Inert.svelte';
	import Media from './Media.svelte';

	// The target mapping of a notice. The notice names an address the server could not match. The
	// moderator says what it points to, sees what the server found (a post is read before anything
	// is changed), and only then confirms. The address itself is shown as text, never as a link.
	type Props = { report: ModReport; onmapped: () => Promise<void> };
	let { report, onmapped }: Props = $props();

	const suggestion = untrack(() => suggestTarget(report.target_url));
	let type: MapType = $state(suggestion?.type ?? 'post');
	let id = $state('');
	let stage: MapStage = $state('form');
	let found: PostView | null = $state(null);
	let error = $state('');
	let locked = $state(false);
	let timer: ReturnType<typeof setTimeout> | undefined;
	let idField: HTMLInputElement | undefined = $state();
	let confirmButton: HTMLButtonElement | undefined = $state();
	const uid = $props.id();
	const TYPES: { value: MapType; label: string }[] = [
		{ value: 'post', label: MOD_TEXT.mapPost },
		{ value: 'comment', label: MOD_TEXT.mapComment },
		{ value: 'user', label: MOD_TEXT.mapUser }
	];

	const control = new MapControl(
		untrack(() => report.id),
		undefined,
		() => {
			stage = control.stage;
			found = control.found;
			error = control.error;
			locked = control.locked();
			clearTimeout(timer);
			const wait = control.holdMs();
			if (wait > 0 && wait !== Infinity)
				timer = setTimeout(() => {
					locked = control.locked();
					if (wait > QUIET_MS) error = '';
				}, wait + 20);
		},
		() => onmapped()
	);

	async function look(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (locked) return;
		await control.lookup(type, id);
		await tick();
		if (control.stage === 'found') confirmButton?.focus();
		else idField?.focus();
	}
</script>

<section class="map" aria-labelledby="{uid}-title">
	<h2 id="{uid}-title">{MOD_TEXT.mapTitle}</h2>
	{#if stage === 'done'}
		<p role="status">{MOD_TEXT.mapDone}</p>
	{:else}
		<p>{MOD_TEXT.mapLead}</p>
		<p class="hint">{MOD_TEXT.address}: <Inert text={report.target_url ?? MOD_TEXT.noAddress} /></p>
		<form novalidate onsubmit={look}>
			<fieldset disabled={stage === 'found' || stage === 'mapping'}>
				<legend>{MOD_TEXT.mapType}</legend>
				{#each TYPES as t (t.value)}
					<label class="choice">
						<input type="radio" name="{uid}-type" value={t.value} bind:group={type} />
						<span>{t.label}</span>
					</label>
				{/each}
				<div class="field">
					<label for="{uid}-id">{MOD_TEXT.mapId}</label>
					<input
						id="{uid}-id"
						type="text"
						inputmode="numeric"
						autocomplete="off"
						autocapitalize="off"
						enterkeyhint="go"
						spellcheck="false"
						bind:this={idField}
						bind:value={id}
						aria-describedby="{uid}-id-hint"
						aria-invalid={error && stage === 'form' ? 'true' : undefined}
					/>
					<p class="hint" id="{uid}-id-hint">{MOD_TEXT.mapIdHint}</p>
				</div>
				{#if suggestion}
					<button
						type="button"
						class="plain"
						onclick={() => {
							type = suggestion.type;
							id = suggestion.id;
						}}
					>
						{MOD_TEXT.mapSuggest}: {suggestion.type === 'post'
							? MOD_TEXT.mapPost
							: MOD_TEXT.mapComment}
						{suggestion.id}
					</button>
				{/if}
			</fieldset>
			{#if stage === 'form'}
				<button type="submit" aria-disabled={locked ? 'true' : undefined}>
					{MOD_TEXT.mapLook}
				</button>
			{/if}
		</form>
		{#if stage === 'found' || stage === 'mapping'}
			<div class="found">
				{#if found}
					<p>{MOD_TEXT.mapFound}</p>
					<dl>
						<dt>{MOD_TEXT.author}</dt>
						<dd><Inert text={found.author.display_name.trim() || found.author.username} /></dd>
						<dt>{MOD_TEXT.caption}</dt>
						<dd>
							{#if found.caption === ''}{MOD_TEXT.noText}{:else}<Inert text={found.caption} />{/if}
						</dd>
					</dl>
					<Media media={found.media} />
				{:else}
					<p>{MOD_TEXT.mapNotChecked}</p>
				{/if}
				<div class="acts">
					<button
						type="button"
						class="plain"
						aria-disabled={stage === 'mapping' ? 'true' : undefined}
						onclick={() => stage === 'found' && control.change()}
					>
						{MOD_TEXT.cancel}
					</button>
					<button
						type="button"
						bind:this={confirmButton}
						aria-disabled={locked || stage === 'mapping' ? 'true' : undefined}
						onclick={() => !locked && void control.confirm()}
					>
						{stage === 'mapping' ? MOD_TEXT.sending : MOD_TEXT.mapConfirm}
					</button>
				</div>
			</div>
		{/if}
		<div class="live" role="alert">
			{#if error}<p class="error">{error}</p>{/if}
		</div>
	{/if}
</section>

<style>
	.map {
		margin-block-start: var(--space-5);
	}
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	p {
		margin: 0 0 var(--space-3);
	}
	.hint {
		color: var(--text-muted);
		font-size: var(--text-sm);
		overflow-wrap: anywhere;
	}
	fieldset {
		min-inline-size: 0;
		margin: 0 0 var(--space-3);
		padding: 0;
		border: 0;
	}
	legend {
		padding: 0;
		font-weight: 600;
	}
	.choice {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: var(--touch);
		margin-block: var(--space-2);
		cursor: pointer;
	}
	.choice input {
		flex: none;
		inline-size: 24px;
		block-size: 24px;
		margin: 0;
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
	input[type='text'] {
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-size: max(1rem, 16px);
	}
	[aria-invalid='true'] {
		border-color: var(--accent);
		border-width: 2px;
	}
	dl {
		margin: 0 0 var(--space-3);
	}
	dt {
		margin-block-start: var(--space-2);
		color: var(--text-muted);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
	.error {
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	.live {
		min-block-size: 4.5em;
		margin-block: var(--space-2);
	}
	.live p {
		margin: 0;
	}
	.acts {
		display: flex;
		flex-wrap: wrap;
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
</style>
