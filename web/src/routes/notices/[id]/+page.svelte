<script lang="ts">
	import '#lib/auth/forms.css';
	import { onDestroy, onMount } from 'svelte';
	import { page } from '$app/state';
	import { loadNoticeStatus, type StatusView } from '#lib/safety/status.ts';
	import { STATUS_TEXT } from '#lib/safety/sentences.ts';

	// The status of a notice (PRD R40). The token is the address's fragment, read here once in the
	// browser and handed to the one request that needs it; it is shown, stored and logged nowhere
	// (safety/status.ts). Without a token, or with a wrong one, the page says exactly what it says
	// for a notice that does not exist.
	let view = $state<StatusView | null>(null);
	let busy = $state(false);
	let controller: AbortController | null = null;

	const when = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
	const shown = (iso: string): string => {
		const t = Date.parse(iso);
		return Number.isNaN(t) ? '' : when.format(t);
	};

	async function load(): Promise<void> {
		controller?.abort();
		const mine = (controller = new AbortController());
		busy = true;
		try {
			const next = await loadNoticeStatus(page.params.id ?? '', location.hash, mine.signal);
			if (!mine.signal.aborted) view = next;
		} catch {
			// An abort: a newer load answers.
		} finally {
			if (controller === mine) busy = false;
		}
	}

	onMount(() => void load());
	onDestroy(() => controller?.abort());
</script>

<svelte:head>
	<title>{STATUS_TEXT.title} · {__PRODUCT_NAME__}</title>
	<meta name="referrer" content="no-referrer" />
</svelte:head>

<section class="auth" aria-labelledby="status-title">
	<h1 id="status-title">{STATUS_TEXT.title}</h1>
	<div role="status">
		{#if view === null}
			<p class="auth-lead">{STATUS_TEXT.loading}</p>
		{:else if view.kind === 'not_found'}
			<p class="auth-alert">{view.words}</p>
		{:else if view.kind === 'failed'}
			<p class="auth-alert">{view.words}</p>
		{:else}
			<p class="state">{view.words}</p>
			<dl>
				<dt>{STATUS_TEXT.received}</dt>
				<dd><time datetime={view.received_at}>{shown(view.received_at)}</time></dd>
				{#if view.decided_at}
					<dt>{STATUS_TEXT.decided}</dt>
					<dd><time datetime={view.decided_at}>{shown(view.decided_at)}</time></dd>
				{/if}
				{#if view.decision}
					<dt>{STATUS_TEXT.decision}</dt>
					<dd class="decision" dir="auto">{view.decision}</dd>
				{/if}
			</dl>
		{/if}
	</div>
	{#if view && view.kind !== 'not_found'}
		<button class="auth-secondary" type="button" disabled={busy} onclick={load}>
			{STATUS_TEXT.again}
		</button>
	{/if}
</section>

<style>
	.state {
		margin: 0 0 var(--space-4);
		font-weight: 600;
	}
	dl {
		margin: 0 0 var(--space-4);
	}
	dt {
		margin-block-start: var(--space-3);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
	.decision {
		white-space: pre-line;
	}
	button:disabled {
		opacity: 0.55;
	}
</style>
