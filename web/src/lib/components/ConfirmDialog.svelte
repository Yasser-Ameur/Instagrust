<script lang="ts">
	import { onMount } from 'svelte';

	// Asks once before something that cannot be taken back: a modal dialog with a title, one plain
	// sentence of what will happen, Cancel first and the action second. Escape and Cancel close it
	// and give focus back to the control that opened it.
	type Props = {
		title: string;
		sentence: string;
		action: string;
		cancel?: string;
		onconfirm: () => void;
		onclose: () => void;
		opener?: HTMLElement | null;
	};
	let {
		title,
		sentence,
		action,
		cancel = 'Cancel',
		onconfirm,
		onclose,
		opener = null
	}: Props = $props();

	const uid = `confirm-${Math.random().toString(36).slice(2, 8)}`;
	let dialog: HTMLDialogElement | undefined = $state();
	let confirmed = false;

	onMount(() => dialog?.showModal());

	function closed(): void {
		onclose();
		if (!confirmed) opener?.focus();
	}
</script>

<dialog
	bind:this={dialog}
	aria-labelledby="{uid}-title"
	aria-describedby="{uid}-text"
	onclose={closed}
>
	<h2 id="{uid}-title"><bdi>{title}</bdi></h2>
	<p id="{uid}-text">{sentence}</p>
	<div class="pair">
		<button type="button" class="cancel" onclick={() => dialog?.close()}>{cancel}</button>
		<button
			type="button"
			class="act"
			onclick={() => {
				confirmed = true;
				onconfirm();
				dialog?.close();
			}}
		>
			{action}
		</button>
	</div>
</dialog>

<style>
	dialog {
		inline-size: min(26rem, calc(100vw - 2 * var(--gutter)));
		padding: var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
		color: var(--text);
		overflow-wrap: anywhere;
	}
	dialog::backdrop {
		background: rgb(0 0 0 / 0.5);
	}
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-base);
	}
	p {
		margin: 0 0 var(--space-4);
	}
	.pair {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--space-2);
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
		cursor: pointer;
	}
	.act {
		border-color: var(--accent);
		color: var(--accent);
	}
</style>
