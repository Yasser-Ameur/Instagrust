<script lang="ts">
	import '#lib/auth/forms.css';
	import type { ExportShown } from '#lib/account/export_watch.ts';
	import { onMount } from 'svelte';
	import { EXPORT_WORDS, day, exportExpired } from '#lib/account/words.ts';
	import { exportLinkDays } from '#lib/limits.ts';
	import { keptMeta, loadMeta } from '#lib/meta.ts';

	// What the export screen shows for each state of the person's export. The download is a link to
	// the address the server gave, which the page never builds or fetches itself.
	let {
		shown,
		failure,
		busy,
		onrequest
	}: { shown: ExportShown; failure: string; busy: boolean; onrequest: () => void } = $props();

	// The answer of GET /meta, for how long an export link works.
	let meta = $state(keptMeta());
	onMount(() => {
		void loadMeta().then((answer) => (meta = answer ?? meta));
	});

	const canAsk = $derived(
		shown.kind === 'none' ||
			shown.kind === 'failed' ||
			shown.kind === 'expired' ||
			shown.kind === 'gone'
	);
</script>

<div id="export-alert" role="alert" tabindex="-1">
	{#if failure}<p class="auth-alert">{failure}</p>{/if}
</div>

<div role="status" class="state">
	{#if shown.kind === 'building'}
		<p>{EXPORT_WORDS.building}</p>
	{:else if shown.kind === 'ready'}
		<p>{EXPORT_WORDS.ready}</p>
	{:else if shown.kind === 'failed'}
		<p>{EXPORT_WORDS.failed}</p>
	{:else if shown.kind === 'expired'}
		<p>{exportExpired(exportLinkDays(meta))}</p>
	{:else if shown.kind === 'gone'}
		<p>{EXPORT_WORDS.gone}</p>
	{/if}
</div>

{#if shown.kind === 'ready'}
	<p>
		<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the server's own address of the archive, an absolute http link checked by shownFrom -->
		<a class="auth-button download" href={shown.url} rel="noopener noreferrer">
			{EXPORT_WORDS.download}
		</a>
	</p>
	{#if shown.expiresAt}<p class="auth-hint">{EXPORT_WORDS.until(day(shown.expiresAt))}</p>{/if}
{/if}

{#if canAsk}
	<button
		class="auth-button"
		type="button"
		disabled={busy}
		aria-busy={busy ? 'true' : undefined}
		onclick={onrequest}
	>
		{EXPORT_WORDS.ask}
	</button>
{/if}

<h2>{EXPORT_WORDS.holds.title}</h2>
<ul>
	{#each EXPORT_WORDS.holds.items as item (item)}<li>{item}</li>{/each}
</ul>
{#each EXPORT_WORDS.rules as rule (rule)}<p class="rule">{rule}</p>{/each}

<style>
	h2 {
		margin: var(--space-5) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	ul {
		margin: 0 0 var(--space-4);
		padding-inline-start: var(--space-5);
	}
	li + li {
		margin-block-start: var(--space-1);
	}
	.rule {
		margin: 0 0 var(--space-3);
	}
	.state:empty {
		display: none;
	}
	.state p {
		margin: 0 0 var(--space-3);
	}
	.download {
		text-decoration: none;
		text-align: center;
	}
</style>
