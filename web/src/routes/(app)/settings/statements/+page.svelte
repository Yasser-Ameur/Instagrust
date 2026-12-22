<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { resolve } from '$app/paths';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import { PRIVACY_TEXT, STATEMENTS_TEXT } from '#lib/safety/sentences.ts';
	import { StatementsControl, type StatementShown } from '#lib/safety/statements.ts';

	// The statements of reasons the account received, newest first (DSA article 17). Every field is
	// text from the server shown as text, never as markup.
	let items: StatementShown[] = $state.raw([]);
	let loaded = $state(false);
	let loading = $state(false);
	let more = $state(false);
	let error = $state('');
	let list: HTMLElement | undefined = $state();

	const control = new StatementsControl(undefined, () => {
		items = [...control.items];
		loaded = control.loaded;
		loading = control.loading;
		more = control.more;
		error = control.error;
	});

	const when = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
	const shown = (iso: string): string => {
		const t = Date.parse(iso);
		return Number.isNaN(t) ? '' : when.format(t);
	};

	onMount(() => void control.load());

	async function loadMore(): Promise<void> {
		const before = control.items.length;
		await control.load();
		await tick();
		list?.querySelectorAll<HTMLElement>('article')[before]?.focus();
	}
</script>

<svelte:head>
	<title>{STATEMENTS_TEXT.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<SettingsBack parent={resolve('/(app)/settings/privacy')} title={STATEMENTS_TEXT.title} />
<section aria-labelledby="statements-title">
	<h1 id="statements-title">{STATEMENTS_TEXT.title}</h1>
	<p class="lead">{STATEMENTS_TEXT.lead}</p>
	<div role="alert">
		{#if error}<p class="error">{error}</p>{/if}
	</div>
	{#if loaded && items.length === 0}
		<p class="lead">{STATEMENTS_TEXT.empty}</p>
	{:else if !loaded && loading}
		<p class="lead">{PRIVACY_TEXT.loading}</p>
	{/if}
	{#if !loaded && !loading && error}
		<button type="button" onclick={() => void control.load()}>Try again</button>
	{/if}
	<div bind:this={list}>
		{#each items as s (s.id)}
			<article tabindex="-1" aria-label="{s.decision}, {shown(s.sent)}">
				<h2>{s.decision}</h2>
				<dl>
					<dt>{STATEMENTS_TEXT.about}</dt>
					<dd>{s.about}</dd>
					<dt>{STATEMENTS_TEXT.ground}</dt>
					<dd>{s.ground}</dd>
					<dt>{STATEMENTS_TEXT.reference}</dt>
					<dd>{s.reference}</dd>
					<dt>{STATEMENTS_TEXT.facts}</dt>
					<dd>{s.facts}</dd>
					<dt>{STATEMENTS_TEXT.maker}</dt>
					<dd>{s.maker}</dd>
					<dt>{STATEMENTS_TEXT.redress}</dt>
					<dd>{s.redress}</dd>
					<dt>{STATEMENTS_TEXT.received}</dt>
					<dd><time datetime={s.sent}>{shown(s.sent)}</time></dd>
				</dl>
			</article>
		{/each}
	</div>
	{#if more}
		<button type="button" disabled={loading} onclick={loadMore}>
			{loading ? PRIVACY_TEXT.loading : PRIVACY_TEXT.more}
		</button>
	{/if}
</section>

<style>
	h1 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-xl);
	}
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	.lead,
	.error {
		margin: 0 0 var(--space-3);
		font-size: var(--text-sm);
	}
	.lead {
		color: var(--text-muted);
	}
	.error {
		color: var(--accent);
		font-weight: 600;
	}
	article {
		margin-block-end: var(--space-4);
		padding: var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
	}
	article:focus {
		outline: 2px solid var(--accent);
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
		white-space: pre-wrap;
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
