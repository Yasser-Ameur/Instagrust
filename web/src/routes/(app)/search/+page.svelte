<script lang="ts">
	import { onDestroy, onMount, tick } from 'svelte';
	import { replaceState } from '$app/navigation';
	import { page } from '$app/state';
	import { api } from '#lib/api/client.ts';
	import type { FeedPage, PostView } from '#lib/api/types.ts';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import PostGrid from '#lib/components/PostGrid.svelte';
	import { feedMessage } from '#lib/feed/messages.ts';
	import {
		MAX_QUERY,
		UserSearch,
		moveFocus,
		searchUsers,
		type SearchSnapshot
	} from '#lib/feed/search.ts';
	import { searchHref } from '#lib/feed/links.ts';
	import { focusInside, landFocus } from '#lib/focus.ts';
	import UserRow from '#lib/feed/UserRow.svelte';

	// Username prefix search. The query starts from ?q= (the home page's search box sends it) and
	// follows the box in the address, never in storage. The arrow keys move from the box through the
	// results; Escape goes back to the box.

	const search = new UserSearch({ search: searchUsers });
	let snap: SearchSnapshot = $state.raw(search.snapshot);
	let statusLine: HTMLElement | undefined = $state();
	let results: HTMLElement | undefined = $state();
	const stop = search.subscribe(async (s) => {
		const had = focusInside(results);
		snap = s;
		await tick();
		landFocus(had, statusLine);
	});

	let value = $state(page.url.searchParams.get('q') ?? '');
	let box: HTMLInputElement | undefined = $state();

	function oninput(): void {
		search.input(value);
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- searchHref builds /search with an encoded query
		replaceState(searchHref(value.trim()), {});
	}

	// The box takes focus on arrival only where a keyboard is at hand. On a touch screen a focus
	// in code opens no keyboard but would hide the bottom bar, so the user taps the box instead.
	onMount(async () => {
		if (value !== '') search.input(value);
		await tick();
		if (!matchMedia('(pointer: coarse)').matches) box?.focus();
	});

	// Before anything is typed the page shows what is popular now: the popular reels the server
	// already serves for the reels page (GET /feed/reels?mode=popular), as a grid of tiles.
	let explore: PostView[] = $state.raw([]);
	let exploreDone = $state(false);
	let exploreFailed = $state(false);
	const gone = new AbortController();
	onMount(() => {
		api<FeedPage>('GET', '/feed/reels?mode=popular&limit=30', undefined, {
			signal: gone.signal
		}).then(
			(page) => {
				explore = Array.isArray(page?.items) ? page.items : [];
				exploreDone = true;
			},
			() => {
				if (gone.signal.aborted) return;
				exploreFailed = true;
				exploreDone = true;
			}
		);
	});

	function clear(): void {
		value = '';
		oninput();
		box?.focus();
	}

	onDestroy(() => {
		gone.abort();
		stop();
		search.dispose();
	});

	function links(): HTMLAnchorElement[] {
		return results ? [...results.querySelectorAll<HTMLAnchorElement>('a[data-index]')] : [];
	}

	function onkeydown(event: KeyboardEvent): void {
		const all = links();
		const current = all.indexOf(document.activeElement as HTMLAnchorElement);
		const target = moveFocus(current, event.key, all.length);
		if (target === null) return;
		event.preventDefault();
		if (target < 0) box?.focus();
		else all[target]?.focus();
	}

	const status = $derived.by(() => {
		switch (snap.status) {
			case 'too_long':
				return `Usernames are at most ${MAX_QUERY} characters.`;
			case 'done':
				return snap.results.length === 0
					? 'No users found.'
					: `${snap.results.length} ${snap.results.length === 1 ? 'user' : 'users'} found.`;
			case 'error':
				return feedMessage('search', snap.failure);
			default:
				return '';
		}
	});
</script>

<svelte:head>
	<title>Search · {__PRODUCT_NAME__}</title>
</svelte:head>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<!-- The arrow keys move focus among the box and the result links inside this wrapper. -->
<section class="search wide-page" aria-labelledby="search-title" {onkeydown}>
	<h1 id="search-title" class="visually-hidden">Search</h1>
	<form role="search" onsubmit={(e) => e.preventDefault()}>
		<label class="visually-hidden" for="search-box">Search by username</label>
		<span class="field">
			<span class="glass" aria-hidden="true"><NavIcon name="search" size={18} /></span>
			<input
				id="search-box"
				type="search"
				inputmode="search"
				enterkeyhint="search"
				autocomplete="off"
				autocapitalize="none"
				autocorrect="off"
				spellcheck="false"
				dir="auto"
				placeholder="Search"
				aria-describedby="search-status"
				bind:this={box}
				bind:value
				{oninput}
			/>
			{#if value !== ''}
				<button class="clear" type="button" aria-label="Clear search" onclick={clear}>
					<NavIcon name="close" size={16} />
				</button>
			{/if}
		</span>
	</form>
	<p
		id="search-status"
		class="status visually-hidden"
		role="status"
		tabindex="-1"
		bind:this={statusLine}
	>
		{status}
	</p>
	<ul class="users" bind:this={results}>
		{#each snap.results as user, i (user.id)}
			<UserRow {user} index={i} />
		{/each}
	</ul>
	{#if value.trim() === ''}
		<section class="explore" aria-labelledby="explore-title">
			<h2 id="explore-title" class="visually-hidden">Popular reels</h2>
			{#if !exploreDone}
				<ul class="sk-grid" aria-hidden="true">
					{#each Array.from({ length: 12 }, (_, i) => i) as i (i)}
						<li class="skeleton"></li>
					{/each}
				</ul>
			{:else if explore.length > 0}
				<PostGrid posts={explore} variant="explore" />
			{:else}
				<p class="hint">
					{exploreFailed ? 'Popular reels could not be loaded.' : 'Type a username to find people.'}
				</p>
			{/if}
		</section>
	{/if}
</section>

<style>
	/* On a phone the field is the screen's bar. */
	form {
		position: sticky;
		inset-block-start: 0;
		z-index: 2;
		padding: calc(env(safe-area-inset-top) + var(--space-2)) var(--space-3) var(--space-2);
		background: var(--bg);
	}
	@media (min-width: 768px) {
		form {
			inset-block-start: 0;
			max-inline-size: var(--column);
			margin-inline: auto;
			padding: var(--space-4) 0 var(--space-2);
		}
		.users,
		.status {
			max-inline-size: var(--column);
			margin-inline: auto;
		}
	}
	.field {
		position: relative;
		display: flex;
		align-items: center;
	}
	.glass {
		position: absolute;
		inset-inline-start: var(--space-3);
		display: inline-flex;
		color: var(--text-muted);
		pointer-events: none;
	}
	input {
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: var(--space-2) var(--touch) var(--space-2) 40px;
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-size: max(1rem, 16px);
		appearance: none;
	}
	/* The caret and a thin inset edge show the focus, not the global ring. */
	input:focus-visible {
		outline: none;
		box-shadow: inset 0 0 0 1px var(--text-muted);
	}
	@media (min-width: 768px) {
		input {
			min-block-size: var(--touch);
		}
	}
	input::placeholder {
		color: var(--text-muted);
	}
	input::-webkit-search-cancel-button {
		display: none;
	}
	.clear {
		position: absolute;
		inset-inline-end: 0;
		display: grid;
		place-items: center;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: none;
		color: var(--text-muted);
		cursor: pointer;
	}
	.status {
		margin: 0;
		padding: 0 var(--gutter);
		min-block-size: 1.5em;
		color: var(--text-muted);
		font-size: var(--text-chrome);
		overflow-wrap: anywhere;
	}
	.users {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.explore {
		margin-block-start: var(--space-2);
	}
	.sk-grid {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 2px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.sk-grid li {
		aspect-ratio: 1;
	}
	.hint {
		margin: 0;
		padding: var(--space-5) var(--gutter);
		color: var(--text-muted);
		text-align: center;
	}
	@media (min-width: 768px) {
		.sk-grid {
			gap: 4px;
		}
	}
</style>
