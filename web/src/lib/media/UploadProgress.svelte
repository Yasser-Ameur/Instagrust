<script lang="ts">
	// An upload's progress bar with its cancel control. The bar is named for assistive technology;
	// the spoken percentages come from the page's live region, at fifths only.
	type Props = { sent: number; total: number; label: string; oncancel: () => void };

	let { sent, total, label, oncancel }: Props = $props();

	const percent = $derived(total === 0 ? 100 : Math.floor((sent * 100) / total));
</script>

<div class="upload-progress">
	<progress max="100" value={percent} aria-label={label}></progress>
	<span class="upload-percent" aria-hidden="true">{percent}%</span>
	<button class="auth-secondary" type="button" onclick={oncancel}>Cancel upload</button>
</div>

<style>
	.upload-progress {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2) var(--space-3);
		margin: var(--space-3) 0;
	}
	progress {
		flex: 1 1 10rem;
		min-inline-size: 0;
		block-size: 8px;
		accent-color: var(--accent);
	}
	.upload-percent {
		min-inline-size: 3.5ch;
		font-variant-numeric: tabular-nums;
		color: var(--text-muted);
	}
</style>
