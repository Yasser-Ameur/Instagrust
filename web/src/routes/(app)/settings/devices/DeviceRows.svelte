<script lang="ts">
	import type { DeviceRow, ListView } from './devices.ts';
	import { DEVICES_TEXT } from './words.ts';

	// The device list: loading, empty, failed or the rows. Every row has the same lines and an
	// action area of one fixed height, so a call that settles changes no size. A name a user gave a
	// device is in <bdi> and wraps; it is never inside a sentence.
	let {
		view,
		onremove,
		onretry
	}: {
		view: ListView;
		onremove: (row: DeviceRow) => void;
		onretry: () => void;
	} = $props();
</script>

<div class="state" role="status" aria-live="polite">
	{#if view.status === 'loading'}
		<p class="hint" aria-busy="true">{DEVICES_TEXT.loading}</p>
	{:else if view.status === 'error'}
		<p class="hint">{DEVICES_TEXT.failed}</p>
	{:else}
		<p class="hint">{view.said}</p>
	{/if}
</div>

{#if view.status === 'loading'}
	<!-- Room for the rows, so what sits below them does not jump when they arrive. -->
	<div class="holder" aria-hidden="true"></div>
{:else if view.status === 'error'}
	<button class="plain" type="button" onclick={onretry}>{DEVICES_TEXT.retry}</button>
{:else if view.status === 'ready' && view.rows.length === 0}
	<p class="empty">{DEVICES_TEXT.empty}</p>
{:else if view.status === 'ready'}
	<ul class="rows">
		{#each view.rows as row (row.id)}
			<li data-id={row.id} class:gone={row.state === 'removed'}>
				<div class="name">
					<bdi>{row.name}</bdi>
					{#if row.own}<span class="tag">{DEVICES_TEXT.thisBrowser}</span>{/if}
				</div>
				<p class="meta">{row.stateWords}</p>
				<p class="meta">{row.added}</p>
				<p class="meta">{row.confirmed}</p>
				<div class="act">
					{#if row.state === 'removed'}
						<span class="done">{DEVICES_TEXT.removed}</span>
					{:else}
						<button
							type="button"
							class="remove"
							aria-disabled={view.locked ? 'true' : undefined}
							aria-label="{DEVICES_TEXT.remove} {row.name}"
							onclick={() => onremove(row)}
						>
							{DEVICES_TEXT.remove}
						</button>
					{/if}
				</div>
			</li>
		{/each}
	</ul>
{/if}

<style>
	.state {
		min-block-size: calc(var(--text-sm) * 1.6 * 2);
		margin-block-end: var(--space-3);
	}
	.holder {
		min-block-size: 20rem;
	}
	.hint,
	.meta {
		margin: 0;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.empty {
		margin: 0 0 var(--space-4);
		overflow-wrap: anywhere;
	}
	.rows {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		margin: 0 0 var(--space-5);
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		padding: var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		overflow-wrap: anywhere;
	}
	li.gone {
		border-style: dashed;
	}
	.name {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: var(--space-2);
		font-weight: 600;
	}
	.tag {
		color: var(--accent);
		font-size: var(--text-sm);
	}
	.act {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		min-block-size: var(--touch);
	}
	.done {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		touch-action: manipulation;
		cursor: pointer;
	}
	button[aria-disabled='true'] {
		opacity: 0.55;
		cursor: not-allowed;
	}
	.remove {
		color: var(--accent);
	}
</style>
