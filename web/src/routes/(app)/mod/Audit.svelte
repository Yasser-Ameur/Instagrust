<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { AuditControl, detailText } from '#lib/mod/audit.ts';
	import type { AuditRow } from '#lib/mod/api.ts';
	import { MOD_TEXT } from '#lib/mod/sentences.ts';
	import Inert from './Inert.svelte';

	// The audit log, newest first, read only. Every value is text from the server and is shown as
	// inert text with its hidden characters marked.
	let rows: AuditRow[] = $state.raw([]);
	let loaded = $state(false);
	let loading = $state(false);
	let more = $state(false);
	let error = $state('');
	let list: HTMLElement | undefined = $state();

	const control = new AuditControl(undefined, () => {
		rows = [...control.rows];
		loaded = control.loaded;
		loading = control.loading;
		more = control.more;
		error = control.error;
	});

	const when = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'medium' });
	const shown = (iso: string): string => {
		const t = Date.parse(iso);
		return Number.isNaN(t) ? '' : when.format(t);
	};

	onMount(() => void control.load());

	async function loadMore(): Promise<void> {
		const before = control.rows.length;
		await control.load();
		await tick();
		list?.querySelectorAll<HTMLElement>('article')[before]?.focus();
	}
</script>

<svelte:head>
	<title>{MOD_TEXT.auditTitle} · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="audit" aria-labelledby="audit-title" data-screen={page.url.pathname}>
	<a class="back" href={resolve('/(app)/mod')}>{MOD_TEXT.back}</a>
	<h1 id="audit-title">{MOD_TEXT.auditTitle}</h1>
	<p class="lead">{MOD_TEXT.auditLead}</p>
	<div class="live" role="alert">
		{#if error}<p class="error">{error}</p>{/if}
	</div>
	{#if loaded && rows.length === 0}
		<p class="lead">{MOD_TEXT.auditEmpty}</p>
	{:else if !loaded && loading}
		<p class="lead">{MOD_TEXT.loading}</p>
	{/if}
	{#if !loaded && !loading && error}
		<button type="button" onclick={() => void control.load()}>{MOD_TEXT.tryAgain}</button>
	{/if}
	<div bind:this={list}>
		{#each rows as r (r.id)}
			<article tabindex="-1" aria-label="{r.action}, {shown(r.at)}">
				<h2><Inert text={r.action} /></h2>
				<dl>
					<dt>{MOD_TEXT.on}</dt>
					<dd><time datetime={r.at}>{shown(r.at)}</time></dd>
					<dt>{MOD_TEXT.by}</dt>
					<dd>{r.actor_id ?? MOD_TEXT.nobody}</dd>
					<dt>{MOD_TEXT.content}</dt>
					<dd><Inert text={r.object_type} /> <Inert text={r.object_id} /></dd>
					<dt>{MOD_TEXT.detail}</dt>
					<dd><Inert text={detailText(r.detail)} /></dd>
				</dl>
			</article>
		{/each}
	</div>
	{#if more}
		<button type="button" disabled={loading} onclick={loadMore}>
			{loading ? MOD_TEXT.loading : MOD_TEXT.more}
		</button>
	{/if}
</section>

<style>
	.audit {
		max-inline-size: 36rem;
		margin-inline: auto;
		padding: var(--space-5) var(--gutter);
	}
	.back {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		margin-block-end: var(--space-2);
		color: var(--text);
		font-weight: 600;
	}
	h1 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-xl);
	}
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-base);
	}
	.lead {
		margin: 0 0 var(--space-3);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.live {
		min-block-size: 1.5em;
	}
	.error {
		margin: 0 0 var(--space-3);
		color: var(--accent);
		font-weight: 600;
	}
	article {
		margin-block-end: var(--space-2);
		padding: var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		overflow-wrap: anywhere;
	}
	article:focus {
		outline: 2px solid var(--focus);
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
	button:disabled {
		opacity: 0.55;
	}
</style>
