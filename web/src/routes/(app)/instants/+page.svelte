<script lang="ts">
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import PageBar from '#lib/components/PageBar.svelte';
	import { loadHidden, loadTray, type Tile } from '#lib/instants/client.ts';
	import { failureSentence } from '#lib/instants/failure.ts';
	import { SCREENSHOT, WORDS, agePhrase } from '#lib/instants/words.ts';
	import { network } from '#lib/online.svelte.ts';

	// The Instants screen: the unopened ones from people you follow back, newest first, as blank
	// tiles with the sender's name and age (the photo is never shown before it is opened), a button
	// to send one and a link to the ones you sent.
	let tiles: Tile[] = $state.raw([]);
	let phase = $state<'loading' | 'ready' | 'failed'>('loading');
	let hidden = $state(false);
	let failure = $state('');

	async function load(): Promise<void> {
		phase = 'loading';
		try {
			const [setting, tray] = await Promise.all([loadHidden(), loadTray()]);
			hidden = setting.hidden;
			tiles = tray;
			phase = 'ready';
			failure = '';
		} catch (e) {
			failure = failureSentence(e);
			phase = 'failed';
		}
	}

	onMount(() => void load());
</script>

<svelte:head><title>{WORDS.title} · {__PRODUCT_NAME__}</title></svelte:head>

<PageBar heading back={resolve('/(app)/chat')} title={WORDS.title} />

<header class="top">
	<nav aria-label="Instants">
		<a class="button primary" href={resolve('/(app)/instants/send')}>{WORDS.capture}</a>
		<a class="button" href={resolve('/(app)/instants/archive')}>{WORDS.yours}</a>
	</nav>
</header>

<p class="help">{WORDS.help} {SCREENSHOT}</p>

{#if !network.online}
	<p class="note" role="status">{WORDS.offline}</p>
{/if}

{#if phase === 'loading'}
	<p class="note" role="status">{WORDS.loading}</p>
{:else if phase === 'failed'}
	<p class="note" role="alert">{failure || WORDS.loadFailed}</p>
	<button class="button" type="button" onclick={() => void load()}>{WORDS.retry}</button>
{:else if hidden}
	<p class="note">
		{WORDS.hidden}
		<a href={resolve('/(app)/settings/instants')}>{WORDS.showSettings}</a>
	</p>
{:else if tiles.length === 0}
	<p class="note">{WORDS.empty}</p>
{:else}
	<ul class="tiles">
		{#each tiles as tile (tile.id)}
			<li>
				<a
					class="tile"
					href={resolve('/(app)/instants/[id]', { id: tile.id })}
					aria-label={WORDS.tile(
						tile.author.display_name || tile.author.username,
						agePhrase(tile.created_at)
					)}
				>
					<span class="blank" aria-hidden="true"></span>
					<strong><bdi>{tile.author.display_name || tile.author.username}</bdi></strong>
					<span class="age">{agePhrase(tile.created_at)}</span>
				</a>
			</li>
		{/each}
	</ul>
{/if}

<style>
	.top {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: flex-start;
		gap: var(--space-3);
		padding: var(--space-3) var(--gutter) 0;
	}
	nav {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	.help,
	.note {
		margin: var(--space-3) 0;
		padding: 0 var(--gutter);
		max-inline-size: var(--column);
		color: var(--text-muted);
		overflow-wrap: anywhere;
	}
	.button {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		text-decoration: none;
		cursor: pointer;
	}
	.button.primary {
		background: var(--accent);
		color: var(--on-accent);
	}
	button.button {
		margin: 0 var(--gutter);
	}
	a:focus-visible,
	button:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	.tiles {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(8.5rem, 1fr));
		gap: var(--space-3);
		margin: 0;
		padding: 0 var(--gutter);
		list-style: none;
	}
	.tile {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		padding: var(--space-2);
		border-radius: var(--radius);
		background: var(--surface);
		color: var(--text);
		text-decoration: none;
		min-block-size: var(--touch);
		overflow-wrap: anywhere;
	}
	.blank {
		display: block;
		aspect-ratio: 3 / 4;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
	}
	.age {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
</style>
