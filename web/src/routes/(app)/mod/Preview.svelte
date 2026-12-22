<script lang="ts">
	import type { ActionBody } from '#lib/mod/api.ts';
	import { previewOf } from '#lib/mod/action.ts';
	import { MOD_TEXT, SHOWN } from '#lib/mod/sentences.ts';
	import Inert from './Inert.svelte';

	// What the decision will do, before it is sent: the statement of reasons the owner will receive,
	// built from the very body the request carries and worded as the owner's own statements page
	// words it. A decision with no statement says so and says what the reporters are told.
	let { body, what }: { body: ActionBody; what: { verb: string; rest: string } } = $props();
	const preview = $derived(previewOf(body));
</script>

<p class="what">
	<strong>{what.verb}</strong>
	{what.rest}
</p>
<section class="preview" aria-label={MOD_TEXT.statementTitle}>
	{#if preview.statement}
		<h3>{MOD_TEXT.statementTitle}</h3>
		<dl>
			<dt>{SHOWN.labels.decision}</dt>
			<dd>{preview.statement.decision}</dd>
			<dt>{SHOWN.labels.about}</dt>
			<dd>{preview.statement.about}</dd>
			<dt>{SHOWN.labels.ground}</dt>
			<dd>{preview.statement.ground}</dd>
			<dt>{SHOWN.labels.reference}</dt>
			<dd><Inert text={preview.statement.reference} /></dd>
			<dt>{SHOWN.labels.facts}</dt>
			<dd><Inert text={preview.statement.facts} /></dd>
			<dt>{SHOWN.labels.maker}</dt>
			<dd>{preview.statement.maker}</dd>
			{#if preview.duration}
				<dt>{MOD_TEXT.duration}</dt>
				<dd>{preview.duration}</dd>
			{/if}
			<dt>{SHOWN.labels.redress}</dt>
			<dd>{preview.statement.redress}</dd>
		</dl>
	{:else}
		{#each preview.notes as note (note)}<p>{note}</p>{/each}
	{/if}
</section>

<style>
	.what {
		margin: 0 0 var(--space-2);
		overflow-wrap: anywhere;
	}
	h3 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-base);
	}
	dl {
		margin: 0;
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
	p {
		margin: 0 0 var(--space-2);
	}
</style>
