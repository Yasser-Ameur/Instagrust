<script lang="ts">
	import { onDestroy, onMount, tick } from 'svelte';
	import { QUIET_MS } from '#lib/safety/guard.ts';
	import { personHref } from '#lib/safety/href.ts';
	import { PeopleControl, type Kind, type PersonRow } from '#lib/safety/people.ts';
	import { BLOCKS_TEXT, MUTES_TEXT, PRIVACY_TEXT } from '#lib/safety/sentences.ts';
	import Avatar from './Avatar.svelte';

	// The accounts a person blocked or muted, each with the way to undo it. A row that was undone
	// stays where it is, says so, and offers to put it back, so the list never moves under a
	// finger; it goes at the next visit. While a call runs, and for half a second after it, every
	// button ignores taps (aria-disabled), so a second tap at the same point cannot reach another
	// person. What happened and what failed are in live regions with their space kept free.
	type Props = { kind: Kind };
	let { kind }: Props = $props();

	const words = $derived(kind === 'blocks' ? BLOCKS_TEXT : MUTES_TEXT);

	let items: PersonRow[] = $state.raw([]);
	let loaded = $state(false);
	let loading = $state(false);
	let more = $state(false);
	let status = $state('');
	let error = $state('');
	let locked = $state(false);
	let heading: HTMLElement | undefined = $state();
	let list: HTMLElement | undefined = $state();
	let timer: ReturnType<typeof setTimeout> | undefined;

	// svelte-ignore state_referenced_locally
	const control = new PeopleControl(kind, undefined, () => {
		items = control.items.map((i) => ({ ...i }));
		loaded = control.loaded;
		loading = control.loading;
		more = control.more;
		status = control.status;
		error = control.error || control.loadError;
		locked = control.locked();
		clearTimeout(timer);
		const wait = control.holdMs();
		if (wait > 0 && wait !== Infinity) {
			const limited = wait > QUIET_MS;
			timer = setTimeout(() => {
				locked = control.locked();
				if (limited) error = '';
			}, wait + 20);
		}
	});

	onMount(() => void control.load());
	onDestroy(() => clearTimeout(timer));

	// A tap while the list is held does nothing at all.
	async function act(kind: 'undo' | 'redo', id: string): Promise<void> {
		if (control.locked()) return;
		await control[kind](id);
		await tick();
		list?.querySelector<HTMLElement>(`[data-id="${id}"]`)?.focus({ preventScroll: true });
	}

	async function loadMore(): Promise<void> {
		const before = control.items.length;
		await control.load();
		await tick();
		list?.querySelectorAll<HTMLElement>('li')[before]?.querySelector('a')?.focus();
	}
</script>

<section aria-labelledby="people-title">
	<h1 id="people-title" tabindex="-1" bind:this={heading}>{words.title}</h1>
	<p class="lead">{words.lead}</p>
	<div class="live">
		<p class="status" role="status">{status}</p>
		<div role="alert">
			{#if error}<p class="error">{error}</p>{/if}
		</div>
	</div>
	{#if loaded && items.length === 0}
		<p class="note">{words.empty}</p>
	{:else if !loaded && loading}
		<p class="note">{PRIVACY_TEXT.loading}</p>
	{/if}
	{#if !loaded && !loading && error}
		<button type="button" class="plain" onclick={() => void control.load()}>Try again</button>
	{/if}
	<ul bind:this={list}>
		{#each items as row (row.user.id)}
			{@const href = personHref(row.user.username)}
			{@const shown = row.user.display_name.trim() || row.user.username}
			<li data-id={row.user.id} tabindex="-1">
				{#if href}
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by personHref from a checked username -->
					<a class="who" {href}>
						<Avatar user={row.user} size={40} />
						<span class="names">
							<span class="display"><bdi>{shown}</bdi></span>
							<span class="handle"><bdi>{row.user.username}</bdi></span>
						</span>
					</a>
				{:else}
					<span class="who">
						<Avatar user={row.user} size={40} />
						<span class="names"><span class="display"><bdi>{shown}</bdi></span></span>
					</span>
				{/if}
				<div class="actions">
					{#if row.settled}
						<span class="settled">{words.settled}</span>
						<button
							type="button"
							class="plain"
							aria-label="{words.again} {row.user.username}"
							aria-busy={row.busy ? 'true' : undefined}
							aria-disabled={locked || row.busy ? 'true' : undefined}
							onclick={() => void act('redo', row.user.id)}
						>
							{words.again}
						</button>
					{:else}
						<button
							type="button"
							class="plain"
							aria-label="{kind === 'blocks' ? BLOCKS_TEXT.unblock : MUTES_TEXT.unmute} {row.user
								.username}"
							aria-busy={row.busy ? 'true' : undefined}
							aria-disabled={locked || row.busy ? 'true' : undefined}
							onclick={() => void act('undo', row.user.id)}
						>
							{kind === 'blocks' ? BLOCKS_TEXT.unblock : MUTES_TEXT.unmute}
						</button>
					{/if}
				</div>
			</li>
		{/each}
	</ul>
	{#if more}
		<button type="button" class="plain" disabled={loading} onclick={loadMore}>
			{loading ? PRIVACY_TEXT.loading : PRIVACY_TEXT.more}
		</button>
	{/if}
</section>

<style>
	section {
		max-inline-size: 28rem;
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
	.live {
		/* Room for three lines, so a sentence arriving moves nothing below it. */
		min-block-size: 4.5em;
		margin-block-end: var(--space-2);
	}
	.live p {
		margin: 0;
	}
	.actions {
		display: flex;
		flex-shrink: 0;
		flex-wrap: nowrap;
		align-items: center;
		justify-content: flex-end;
		gap: var(--space-2);
	}
	.settled {
		color: var(--text-muted);
		font-weight: 600;
	}
	.error {
		color: var(--accent);
		font-weight: 600;
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		padding: var(--space-2) 0;
		border-block-end: 1px solid var(--border);
	}
	.who {
		display: flex;
		flex: 1;
		align-items: center;
		gap: var(--space-3);
		min-block-size: var(--touch);
		min-inline-size: 0;
		color: var(--text);
		text-decoration: none;
	}
	.names {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
	}
	.display,
	.handle {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.display {
		font-weight: 600;
	}
	.handle {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: 6rem;
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button:disabled,
	button[aria-disabled='true'] {
		opacity: 0.55;
		cursor: not-allowed;
	}
</style>
