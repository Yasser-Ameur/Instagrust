<script lang="ts">
	import type { Component } from 'svelte';
	import type { ReportTarget } from '#lib/safety/report.ts';

	// The control that opens the report dialog. The dialog's code loads on the first tap, so no
	// feed or profile pays for it at first paint; its failure to load says so in a line. When the
	// dialog closes, focus returns here.
	type Props = {
		target: ReportTarget;
		noun: 'post' | 'comment' | 'profile' | 'note' | 'message' | 'instant';
		// The accessible name; the visible word is the icon's or `label`.
		name: string;
		label?: string;
		icon?: boolean;
	};

	// The words are literals, not imports: this button is part of every feed card's code, and the
	// dialog's own words load with the dialog.
	let { target, noun, name, label = 'Report', icon = false }: Props = $props();

	type Dialog = Component<{
		target: ReportTarget;
		noun: Props['noun'];
		onclose: () => void;
	}>;

	let Dialog: Dialog | null = $state(null);
	let open = $state(false);
	let failed = $state(false);
	let button: HTMLButtonElement | undefined = $state();

	async function show(): Promise<void> {
		failed = false;
		try {
			Dialog ??= (await import('./ReportDialog.svelte')).default;
			open = true;
		} catch {
			failed = true;
		}
	}

	function closed(): void {
		open = false;
		button?.focus({ preventScroll: true });
	}
</script>

<button
	bind:this={button}
	class={icon ? 'action' : 'report-button'}
	type="button"
	aria-label={name}
	aria-haspopup="dialog"
	onclick={show}
>
	{#if icon}
		<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">
			<path d="M5 21V4m0 0h12l-2 4 2 4H5" />
		</svg>
	{:else}
		{label}
	{/if}
</button>
{#if failed}
	<span class="report-failed" role="alert">The report form could not be loaded. Try again.</span>
{/if}
{#if open && Dialog}
	<Dialog {target} {noun} onclose={closed} />
{/if}

<style>
	.report-button {
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-3);
		border: 0;
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--text-muted);
		font: inherit;
		font-size: var(--text-sm);
		font-weight: 600;
		cursor: pointer;
	}
	.report-failed {
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
	}
</style>
