<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import type { UserBrief } from '#lib/api/types.ts';
	import Avatar from '#lib/components/Avatar.svelte';
	import ReportButton from '#lib/components/ReportButton.svelte';
	import PageBar from '#lib/components/PageBar.svelte';
	import { loadMeta } from '#lib/meta.ts';
	import {
		loadKnown,
		loadTray,
		openInstant,
		photoUrl,
		react,
		type Tile
	} from '#lib/instants/client.ts';
	import { ApiFailure } from '#lib/api/client.ts';
	import { Viewer } from '#lib/instants/viewer.svelte.ts';
	import { failureSentence } from '#lib/instants/failure.ts';
	import { REACTIONS, SCREENSHOT, WORDS, agePhrase } from '#lib/instants/words.ts';
	import { network } from '#lib/online.svelte.ts';

	// One Instant. Opening is a button, never a side effect of arriving: the server records the open
	// before it returns the photo, and it is the only time the photo is sent. The photo then lives in
	// this page as one object URL, which is revoked when the view is closed or the page is left.
	// Closing ends the view; nothing here can bring the photo back, and the server would refuse.
	const id = $derived(page.params.id ?? '');

	const v = new Viewer(page.params.id ?? '', {
		open: openInstant,
		url: photoUrl,
		revoke: (u) => URL.revokeObjectURL(u),
		sentence: failureSentence
	});
	const phase = $derived(v.phase);
	const failure = $derived(v.failure);
	const caption = $derived(v.caption);
	const url = $derived(v.url);
	const away = $derived(v.away);
	let author = $state<UserBrief | null>(null);
	let sentAt = $state('');
	let chat = $state(false);
	let chosen = $state('');
	let note = $state('');
	let closeButton: HTMLButtonElement | undefined = $state();

	onMount(() => {
		void (async () => {
			try {
				const tile: Tile | undefined = (await loadTray()).find((t) => t.id === id);
				if (tile) {
					author = tile.author;
					sentAt = tile.created_at;
					v.listed(true);
				} else {
					// Not listed: opened by this reader before, or not theirs. The server tells the
					// author of one they opened, and nothing about any other.
					try {
						author = (await loadKnown(id)).author;
						v.alreadyOpened();
					} catch (e) {
						if (e instanceof ApiFailure && e.code !== 'not_found') throw e;
						v.listed(false);
					}
				}
			} catch (e) {
				v.loadFailed(failureSentence(e));
			}
		})();
		void loadMeta().then((m) => (chat = m?.chat_enabled ?? false));
		// Courtesy only (see `Viewer.away`).
		const visibility = () => v.visible(document.visibilityState !== 'hidden');
		const hide = () => v.visible(false);
		const show = () => v.visible(document.visibilityState !== 'hidden');
		document.addEventListener('visibilitychange', visibility);
		window.addEventListener('blur', hide);
		window.addEventListener('focus', show);
		// Into the back and forward cache the photo does not go: it is dropped when the page is
		// hidden, and a page restored from the cache says Opened, never the photo.
		const leave = () => v.pageHidden();
		const back = (e: PageTransitionEvent) => v.pageShown(e.persisted);
		window.addEventListener('pagehide', leave);
		window.addEventListener('pageshow', back);
		return () => {
			window.removeEventListener('pagehide', leave);
			window.removeEventListener('pageshow', back);
			document.removeEventListener('visibilitychange', visibility);
			window.removeEventListener('blur', hide);
			window.removeEventListener('focus', show);
		};
	});
	onDestroy(() => v.forget());

	async function open(): Promise<void> {
		await v.open();
		if (v.phase === 'viewing') queueMicrotask(() => closeButton?.focus());
	}

	function close(): void {
		v.close();
	}

	async function pick(emoji: string): Promise<void> {
		note = '';
		try {
			await react(id, emoji);
			chosen = emoji;
			note = WORDS.reactionSent;
		} catch (e) {
			note = failureSentence(e);
		}
	}

	const name = $derived(author ? author.display_name || author.username : '');
</script>

<svelte:head><title>{WORDS.title} · {__PRODUCT_NAME__}</title></svelte:head>

{#snippet actions()}
	{#if author}
		<section class="actions" aria-label="Respond">
			<div class="reactions" role="group" aria-label={WORDS.react}>
				{#each REACTIONS as r (r.id)}
					<button
						type="button"
						class="react"
						aria-label={r.name}
						aria-pressed={chosen === r.id}
						onclick={() => void pick(r.id)}
					>
						{r.symbol}
					</button>
				{/each}
			</div>
			<p class="note" role="status">{note}</p>
			<div class="row">
				{#if chat}
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- an app path with a username -->
					<a class="button" href="/chat/new?to={encodeURIComponent(author.username)}&quote=instant">
						{WORDS.reply}
					</a>
				{/if}
				<ReportButton
					target={{ type: 'instant', id }}
					noun="instant"
					name={WORDS.reportName}
					label={WORDS.report}
				/>
			</div>
		</section>
	{/if}
{/snippet}

{#if phase !== 'viewing'}
	<PageBar back={resolve('/(app)/instants')} title={WORDS.title} />
{/if}

<main class="page">
	{#if phase === 'loading'}
		<p role="status">{WORDS.loading}</p>
	{:else if phase === 'failed'}
		<p role="alert">{failure || WORDS.loadFailed}</p>
	{:else if phase === 'gone'}
		<p role="alert">{failure || WORDS.gone}</p>
		<a class="button" href={resolve('/(app)/instants')}>{WORDS.title}</a>
	{:else if phase === 'ready' || phase === 'opening'}
		<div class="from">
			{#if author}<Avatar user={author} size={44} />{/if}
			<div>
				<strong><bdi>{name}</bdi></strong>
				<span class="age">{agePhrase(sentAt)}</span>
			</div>
		</div>
		<p>{WORDS.openWarning}</p>
		<p class="note">{SCREENSHOT}</p>
		{#if !network.online}<p role="status">{WORDS.offline}</p>{/if}
		<button
			class="button primary"
			type="button"
			disabled={phase === 'opening' || !network.online}
			onclick={() => void open()}
		>
			{WORDS.openIt}
		</button>
	{:else if phase === 'opened'}
		<p role="status"><strong>{WORDS.opened}</strong>. {WORDS.gone}</p>
		{@render actions()}
	{/if}
</main>

{#if phase === 'viewing'}
	<div class="viewer" role="dialog" aria-modal="true" aria-label={`Instant from ${name}`}>
		<div class="stage" oncontextmenu={(e) => e.preventDefault()} role="presentation">
			{#if away}
				<p class="away" role="status">{WORDS.hiddenWhileAway}</p>
			{:else}
				<img
					src={url}
					alt={caption ? caption : `Instant from ${name}`}
					draggable="false"
					ondragstart={(e) => e.preventDefault()}
				/>
			{/if}
		</div>
		{#if caption && !away}<p class="caption" dir="auto">{caption}</p>{/if}
		<div class="bar">
			<button bind:this={closeButton} class="button" type="button" onclick={close}>
				{WORDS.close}
			</button>
		</div>
		<div class="under">{@render actions()}</div>
	</div>
{/if}

<style>
	.page {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-3);
		padding: 0 var(--gutter);
		max-inline-size: var(--column);
		overflow-wrap: anywhere;
	}
	.from {
		display: flex;
		align-items: center;
		gap: var(--space-3);
	}
	.age,
	.note {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.button,
	.react {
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
	button:disabled {
		opacity: 0.6;
	}
	.react {
		padding: 0;
		font-size: 1.5rem;
	}
	.react[aria-pressed='true'] {
		box-shadow: inset 0 0 0 2px var(--accent);
	}
	a:focus-visible,
	button:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	.viewer {
		position: fixed;
		inset: 0;
		z-index: 50;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: env(safe-area-inset-top) var(--space-3) env(safe-area-inset-bottom);
		background: var(--bg);
		color: var(--text);
		overflow: auto;
	}
	.stage {
		flex: 1;
		display: grid;
		place-items: center;
		min-block-size: 40dvh;
		user-select: none;
		-webkit-user-select: none;
		-webkit-touch-callout: none;
	}
	.stage img {
		max-inline-size: 100%;
		max-block-size: 70dvh;
		object-fit: contain;
		pointer-events: none;
	}
	.away,
	.caption {
		margin: 0;
		text-align: center;
		overflow-wrap: anywhere;
	}
	.bar {
		display: flex;
		justify-content: flex-end;
		order: -1;
	}
	.under {
		padding-block-end: var(--space-3);
	}
	.viewer :global(.button),
	.viewer :global(.react) {
		background: var(--surface);
		color: var(--text);
	}
	.actions {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}
	.reactions,
	.row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	@media (prefers-reduced-motion: no-preference) {
		.viewer {
			animation: fade 0.15s ease-out;
		}
	}
	@keyframes fade {
		from {
			opacity: 0;
		}
	}
</style>
