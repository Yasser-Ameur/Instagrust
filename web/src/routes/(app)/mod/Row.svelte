<script lang="ts">
	import { resolve } from '$app/paths';
	import type { Row } from '#lib/mod/queue.ts';
	import { MOD_TEXT, REASONS, TARGET_WORDS, ageWords, counts } from '#lib/mod/sentences.ts';

	// One row of the queue: what the report is about, the reason, how many reports are open on it
	// and how long ago it came. It holds no text a user wrote.
	let {
		row,
		now,
		locked,
		tap
	}: { row: Row; now: number; locked: boolean; tap: (event: MouseEvent) => void } = $props();
	const r = $derived(row.item.report);
</script>

<li data-id={r.id}>
	<a
		class="row"
		class:settled={row.settled}
		href={resolve('/(app)/mod/report/[id]', { id: r.id })}
		aria-disabled={locked ? 'true' : undefined}
		onclick={tap}
	>
		<span class="top">
			<span class="kind">{TARGET_WORDS[r.target_type] ?? ''}</span>
			<span class="source">
				{r.source === 'notice' ? MOD_TEXT.sourceNotice : MOD_TEXT.sourceReport}
			</span>
		</span>
		<span class="reason">{REASONS[r.category] ?? r.category}</span>
		<span class="meta">
			{counts(row.item.open_reports_on_target)}. {ageWords(r.created_at, now)}.
		</span>
		{#if row.item.decided_by === 'admin'}
			<span class="flag">{MOD_TEXT.adminDecides}</span>
		{/if}
		{#if row.item.no_eligible_decider}
			<span class="flag">{MOD_TEXT.nobodyDecides}</span>
		{/if}
		<!-- The line of the note is in every row, empty until the row settles, so settling changes no size. -->
		<span class="flag note">{row.settled ? MOD_TEXT.settled : ''}</span>
	</a>
</li>

<style>
	.row {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		min-block-size: var(--touch);
		padding: var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		text-decoration: none;
		touch-action: manipulation;
		overflow-wrap: anywhere;
	}
	.row[aria-disabled='true'] {
		opacity: 0.7;
	}
	.row.settled {
		border-style: dashed;
	}
	.top {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	.source,
	.meta {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.reason {
		font-weight: 600;
	}
	.note {
		min-block-size: 1.5em;
	}
	.flag {
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
</style>
