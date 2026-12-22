<script lang="ts">
	import type { Meta } from '#lib/api/types.ts';
	import { operatorRows, requiredShown } from './operator.ts';

	// Who runs this instance, from GET /meta (the operator's configuration). Every value is text
	// written by the operator and is rendered as text; a link is made only from https or mailto.
	// undefined: /meta has not answered yet. null: it did not answer at all.
	type Props = { meta: Meta | null | undefined };
	let { meta }: Props = $props();

	const operator = $derived(meta?.operator);
	const rows = $derived(operator ? operatorRows(operator) : []);
	// The server says whether the details are published; the page also checks that each required
	// row has something to show, so a value it cannot show never passes for a published one.
	const published = $derived(
		operator !== undefined && operator.published && requiredShown(operator)
	);
</script>

<section class="operator" aria-labelledby="operator-title">
	<h3 id="operator-title">Operator details</h3>
	{#if meta === undefined}
		<p>Loading the operator's details.</p>
	{:else if meta === null}
		<p>The operator's details could not be loaded. Reload the page to try again.</p>
	{:else}
		{#if !published}
			<p class="banner" role="note">This instance has not published its operator details.</p>
		{/if}
		{#if rows.length > 0}
			<dl>
				{#each rows as row (row.label)}
					<dt>{row.label}</dt>
					<dd class:address={row.lines} dir="auto">
						{#if row.href}
							<a href={row.href} rel="external noopener noreferrer">{row.text}</a>
						{:else}
							{row.text}
						{/if}
					</dd>
				{/each}
			</dl>
		{/if}
	{/if}
</section>

<style>
	.operator {
		margin: 0 0 var(--space-3);
		padding: var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
	}
	h3 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-base);
	}
	.banner {
		margin: 0 0 var(--space-2);
		padding: var(--space-2) var(--space-3);
		border: 2px solid var(--accent);
		border-radius: var(--radius-sm);
		font-weight: 700;
	}
	dl {
		margin: 0;
	}
	dt {
		margin-block-start: var(--space-2);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
		/* Text written by the operator may run either way; it never reorders the text around it. */
		unicode-bidi: isolate;
	}
	.address {
		white-space: pre-line;
	}
	p {
		margin: 0;
	}
	a {
		display: inline-block;
		min-block-size: var(--touch);
		line-height: var(--touch);
	}
</style>
