<script lang="ts">
	import { onDestroy } from 'svelte';
	import { me } from '#lib/auth/session.svelte.ts';
	import { GROUP } from '#lib/chat/words.ts';
	import type { Picked } from '#lib/chat/group.ts';
	import Avatar from '#lib/components/Avatar.svelte';
	import { feedMessage } from '#lib/feed/messages.ts';
	import { MAX_QUERY, UserSearch, searchUsers, type SearchSnapshot } from '#lib/feed/search.ts';

	// Picks people for a group by username. The search is the one of the search page. The people
	// picked are listed above the box, each with a control to take them out again; a result is one
	// toggle, so focus stays on it. `room` is how many more people fit, `exclude` the people already
	// in the group, who are shown and cannot be picked.
	type Props = {
		picked: Picked[];
		room: number;
		exclude?: string[];
		disabled?: boolean;
		inputId: string;
		// What the list of people picked is called.
		heading?: string;
	};
	let {
		picked = $bindable(),
		room,
		exclude = [],
		disabled = false,
		inputId,
		heading = GROUP.picked
	}: Props = $props();

	const search = new UserSearch({ search: searchUsers });
	let snap: SearchSnapshot = $state.raw(search.snapshot);
	const stop = search.subscribe((s) => (snap = s));
	onDestroy(() => {
		stop();
		search.dispose();
	});

	let value = $state('');
	let box: HTMLInputElement | undefined = $state();

	const mine = $derived(me.value?.user.id ?? '');
	const results = $derived(snap.results.filter((u) => u.id !== mine));
	const has = (id: string): boolean => picked.some((p) => p.id === id);
	const full = $derived(picked.length >= room);

	function toggle(id: string, name: string): void {
		if (has(id)) picked = picked.filter((p) => p.id !== id);
		else if (!full) picked = [...picked, { id, name }];
	}
	function takeOut(id: string): void {
		picked = picked.filter((p) => p.id !== id);
		box?.focus();
	}
	// Enter inside the box searches and never submits the form that holds it.
	function onkeydown(event: KeyboardEvent): void {
		if (event.key === 'Enter') event.preventDefault();
	}

	const status = $derived.by(() => {
		if (snap.status === 'too_long') return `Usernames are at most ${MAX_QUERY} characters.`;
		if (snap.status === 'loading') return GROUP.searching;
		if (snap.status === 'error') return feedMessage('search', snap.failure);
		if (snap.status === 'done' && results.length === 0) return GROUP.noResults;
		return '';
	});
</script>

<section class="picker" aria-labelledby="{inputId}-picked">
	<h2 id="{inputId}-picked">{heading} <span class="count">({picked.length})</span></h2>
	{#if picked.length === 0}
		<p class="none">{GROUP.nobodyPicked}</p>
	{:else}
		<ul class="chosen">
			{#each picked as p (p.id)}
				<li>
					<span class="who"><bdi>{p.name}</bdi></span>
					<button
						type="button"
						aria-label={`Take ${p.name} out of the group`}
						{disabled}
						onclick={() => takeOut(p.id)}
					>
						{GROUP.removeButton}
					</button>
				</li>
			{/each}
		</ul>
	{/if}
	<p class="room">{GROUP.roomFor(room - picked.length)}</p>

	<label for={inputId}>{GROUP.searchLabel}</label>
	<input
		id={inputId}
		type="search"
		inputmode="search"
		enterkeyhint="search"
		autocomplete="off"
		autocapitalize="none"
		autocorrect="off"
		spellcheck="false"
		dir="auto"
		aria-describedby="{inputId}-status"
		{disabled}
		bind:this={box}
		bind:value
		oninput={() => search.input(value)}
		{onkeydown}
	/>
	<p id="{inputId}-status" class="status" role="status">{status}</p>
	<ul class="found">
		{#each results as u (u.id)}
			{@const name = u.display_name.trim() || u.username}
			<li>
				<Avatar user={u} size={40} />
				<span class="names">
					<span class="display"><bdi>{name}</bdi></span>
					<span class="handle"><bdi>{u.username}</bdi></span>
				</span>
				{#if exclude.includes(u.id)}
					<span class="in">{GROUP.pickedAlready}</span>
				{:else}
					<button
						type="button"
						aria-label={`Add ${name} to the group`}
						aria-pressed={has(u.id)}
						disabled={disabled || (!has(u.id) && full)}
						onclick={() => toggle(u.id, name)}
					>
						{has(u.id) ? 'Picked' : 'Add'}
					</button>
				{/if}
			</li>
		{/each}
	</ul>
</section>

<style>
	.picker {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		min-inline-size: 0;
	}
	h2 {
		margin: 0;
		font-size: var(--text-base);
	}
	.count,
	.none,
	.room,
	.status,
	.handle,
	.in {
		color: var(--text-muted);
	}
	.none,
	.room {
		margin: 0;
	}
	.status {
		margin: 0;
		min-block-size: 1.5em;
		overflow-wrap: anywhere;
	}
	label {
		font-weight: 600;
	}
	input {
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-size: max(1rem, 16px);
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: 3.5rem;
		min-inline-size: 0;
	}
	.who,
	.names {
		display: flex;
		flex: 1;
		flex-direction: column;
		min-inline-size: 0;
		overflow-wrap: anywhere;
	}
	.handle {
		font-size: var(--text-sm);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button[aria-pressed='true'] {
		border-color: var(--accent);
		color: var(--accent);
	}
	button:disabled {
		opacity: 0.6;
	}
</style>
