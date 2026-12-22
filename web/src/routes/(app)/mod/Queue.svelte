<script lang="ts">
	import { onDestroy, onMount, tick } from 'svelte';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { me } from '#lib/auth/session.svelte.ts';
	import { isUrgent } from '#lib/mod/access.ts';
	import { sharedQueue, type Row as RowData } from '#lib/mod/queue.ts';
	import Row from './Row.svelte';
	import { MOD_TEXT } from '#lib/mod/sentences.ts';
	import { QUIET_MS } from '#lib/mod/guard.ts';

	// The queue of open reports, urgent first, then the oldest, as the server lists them. A row
	// holds no text a user wrote: the kind of content, the reason, how many reports are open on it
	// and how long ago it came. Refreshing changes the rows in place and never moves one; reports
	// that arrived meanwhile wait behind a button. While a call runs, and for half a second after,
	// taps on rows do nothing, so a second tap cannot land on whatever moved under the finger.
	const queue = sharedQueue(me.value?.user.id ?? '');
	let rows: RowData[] = $state.raw([]);
	let waiting = $state(0);
	let loaded = $state(false);
	let loading = $state(false);
	let refreshing = $state(false);
	let more = $state(false);
	let status = $state('');
	let error = $state('');
	let locked = $state(false);
	let heading: HTMLElement | undefined = $state();
	let list: HTMLElement | undefined = $state();
	let timer: ReturnType<typeof setTimeout> | undefined;
	const now = Date.now();

	function sync(): void {
		rows = queue.rows.map((r) => ({ ...r }));
		waiting = queue.waiting.length;
		loaded = queue.loaded;
		loading = queue.loading;
		refreshing = queue.refreshing;
		more = queue.more;
		status = queue.status;
		error = queue.error;
		locked = queue.locked();
		clearTimeout(timer);
		const wait = queue.holdMs();
		if (wait > 0 && wait !== Infinity) {
			timer = setTimeout(() => {
				locked = queue.locked();
				if (wait > QUIET_MS) error = '';
			}, wait + 20);
		}
	}

	const stop = queue.subscribe(sync);
	onMount(() => {
		sync();
		if (!queue.loaded) void queue.load();
	});
	onDestroy(() => {
		stop();
		clearTimeout(timer);
	});

	const urgent = $derived(rows.filter((r) => isUrgent(r.item.report.category)));
	const others = $derived(rows.filter((r) => !isUrgent(r.item.report.category)));

	// A tap on a row while the list is held does nothing at all.
	function tap(event: MouseEvent): void {
		if (queue.locked()) event.preventDefault();
	}

	async function loadMore(): Promise<void> {
		const before = queue.rows.length;
		await queue.load();
		await tick();
		list?.querySelectorAll<HTMLElement>('li')[before]?.querySelector('a')?.focus();
	}

	async function showNew(): Promise<void> {
		queue.showNew();
		await tick();
		heading?.focus();
	}
</script>

{#snippet group(title: string, items: RowData[], id: string)}
	{#if items.length > 0}
		<section aria-labelledby={id}>
			<h2 {id}>{title}</h2>
			<ul>
				{#each items as row (row.item.report.id)}
					<Row {row} {now} {locked} {tap} />
				{/each}
			</ul>
		</section>
	{/if}
{/snippet}

<svelte:head>
	<title>{MOD_TEXT.queueTitle} · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="queue" aria-labelledby="queue-title" data-screen={page.url.pathname}>
	<h1 id="queue-title" tabindex="-1" bind:this={heading}>{MOD_TEXT.queueTitle}</h1>
	<p class="lead">{MOD_TEXT.queueLead}</p>
	<div class="bar">
		<button
			type="button"
			class="plain"
			aria-disabled={locked || refreshing || loading ? 'true' : undefined}
			aria-busy={refreshing ? 'true' : undefined}
			onclick={() => !locked && void queue.refresh()}
		>
			{refreshing ? MOD_TEXT.refreshing : MOD_TEXT.refresh}
		</button>
		<a class="plain-link" href={resolve('/(app)/mod/audit')}>{MOD_TEXT.audit}</a>
	</div>
	<div class="notice">
		<div class="live">
			<p class="status" role="status">{status}</p>
			<div role="alert">
				{#if error}<p class="error">{error}</p>{/if}
			</div>
		</div>
		{#if waiting > 0}
			<button type="button" class="plain" onclick={showNew}>{MOD_TEXT.showNew}</button>
		{/if}
	</div>
	{#if loaded && rows.length === 0}
		<p class="note">{MOD_TEXT.empty}</p>
	{:else if !loaded && loading}
		<p class="note">{MOD_TEXT.loading}</p>
	{/if}
	{#if !loaded && !loading && error}
		<button type="button" class="plain" onclick={() => void queue.load()}>
			{MOD_TEXT.tryAgain}
		</button>
	{/if}
	<div bind:this={list}>
		{@render group(MOD_TEXT.urgent, urgent, 'urgent-title')}
		{@render group(MOD_TEXT.others, others, 'others-title')}
	</div>
	{#if more}
		<button
			type="button"
			class="plain wide"
			aria-disabled={locked || loading ? 'true' : undefined}
			onclick={() => !locked && void loadMore()}
		>
			{loading ? MOD_TEXT.loading : MOD_TEXT.more}
		</button>
	{/if}
</section>

<style>
	.queue {
		max-inline-size: 36rem;
		margin-inline: auto;
		padding: var(--space-5) var(--gutter);
	}
	h1 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-xl);
	}
	h1:focus {
		outline: none;
	}
	h2 {
		margin: var(--space-4) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	.lead,
	.status,
	.error,
	.note {
		margin: 0 0 var(--space-3);
		font-size: var(--text-sm);
	}
	.lead,
	.note {
		color: var(--text-muted);
	}
	.bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
		margin-block-end: var(--space-2);
	}
	.notice {
		/* One row for the sentence and the button of new reports, held from the start, so what
		   arrives moves no row below it. */
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: var(--touch);
		margin-block-end: var(--space-2);
	}
	.live {
		flex: 1;
		min-inline-size: 0;
		font-size: var(--text-sm);
		line-height: 1.25;
	}
	.live p {
		margin: 0;
	}
	.error {
		color: var(--accent);
		font-weight: 600;
	}
	ul {
		display: grid;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
	}
	button,
	.plain-link {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: 7rem;
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		text-decoration: none;
		cursor: pointer;
		touch-action: manipulation;
	}
	button.wide {
		inline-size: 100%;
		margin-block: var(--space-2);
	}
	button[aria-disabled='true'] {
		opacity: 0.55;
		cursor: not-allowed;
	}
</style>
