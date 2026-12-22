<script lang="ts">
	import { onMount } from 'svelte';
	import { RelationControl } from '#lib/safety/people.ts';
	import { MENU_TEXT, isolate } from '#lib/safety/sentences.ts';

	// The actions of another person's profile: mute or unmute, block, report. It loads on the first
	// tap of More, so the profile screen does not carry it. A block asks first, with the sentence
	// of what it does, and a mute says what happened in a live region.
	type Props = {
		userId: string;
		username: string;
		name: string;
		muting: boolean;
		onreport: () => void;
		onblocked: () => void;
		onclose: () => void;
	};
	let { userId, username, name, muting, onreport, onblocked, onclose }: Props = $props();

	let isMuting = $state(false);
	let busy = $state(false);
	let status = $state('');
	let error = $state('');
	let root: HTMLElement | undefined = $state();

	// svelte-ignore state_referenced_locally
	const control = new RelationControl(userId, username, muting, undefined, () => {
		isMuting = control.muting;
		busy = control.busy;
		status = control.status;
		error = control.error;
	});
	// svelte-ignore state_referenced_locally
	isMuting = muting;

	onMount(() => root?.querySelector<HTMLElement>('button')?.focus({ preventScroll: true }));

	function keydown(event: KeyboardEvent): void {
		if (event.key !== 'Escape') return;
		event.stopPropagation();
		onclose();
	}

	async function block(): Promise<void> {
		if (await control.block((words) => window.confirm(words))) onblocked();
	}
</script>

<!-- The menu is mounted only while open, so Escape anywhere closes it. -->
<svelte:window onkeydown={keydown} />
<div class="menu" bind:this={root} role="group" aria-label={isolate(name)}>
	<ul>
		<li>
			<button
				type="button"
				aria-pressed={isMuting}
				aria-busy={busy ? 'true' : undefined}
				disabled={busy}
				onclick={() => void control.toggleMute()}
			>
				{isMuting ? MENU_TEXT.unmute : MENU_TEXT.mute}
			</button>
		</li>
		<li>
			<button type="button" disabled={busy} onclick={() => void block()}>{MENU_TEXT.block}</button>
		</li>
		<li>
			<button type="button" aria-haspopup="dialog" onclick={onreport}>{MENU_TEXT.report}</button>
		</li>
	</ul>
	<p class="status" role="status">{status}</p>
	<div role="alert">
		{#if error}<p class="error">{error}</p>{/if}
	</div>
</div>

<style>
	.menu {
		margin-block-start: var(--space-2);
	}
	ul {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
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
		cursor: not-allowed;
	}
	.status,
	.error {
		margin: var(--space-2) 0 0;
		font-size: var(--text-sm);
	}
	.status:empty {
		display: none;
	}
	.error {
		color: var(--accent);
		font-weight: 600;
	}
</style>
