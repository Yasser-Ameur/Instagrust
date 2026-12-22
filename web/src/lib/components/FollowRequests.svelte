<script lang="ts">
	import { onDestroy, onMount, tick } from 'svelte';
	import { FollowRequestsControl, type RequestRow } from '#lib/privacy/requests.ts';
	import { QUIET_MS } from '#lib/safety/guard.ts';
	import { personHref } from '#lib/safety/href.ts';
	import { PRIVACY_TEXT } from '#lib/safety/sentences.ts';
	import Avatar from './Avatar.svelte';

	// The follow requests of a private account: who asked, with Approve and Deny for each, and the
	// number waiting in the heading. A row that was answered stays where it is and says what
	// happened, so the list never moves under a finger; it goes at the next visit. While a call
	// runs, and for half a second after it, every button ignores taps (aria-disabled), so a second
	// tap at the same point cannot reach another person. The sentences for what happened are in
	// live regions with their space kept free, so their arrival moves nothing.
	let items: RequestRow[] = $state.raw([]);
	let loaded = $state(false);
	let loading = $state(false);
	let more = $state(false);
	let count = $state('');
	let status = $state('');
	let error = $state('');
	let locked = $state(false);
	let heading: HTMLElement | undefined = $state();
	let list: HTMLElement | undefined = $state();
	let timer: ReturnType<typeof setTimeout> | undefined;

	const control = new FollowRequestsControl(undefined, () => {
		items = control.items.map((i) => ({ ...i }));
		loaded = control.loaded;
		loading = control.loading;
		more = control.more;
		count = control.count;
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
	async function act(kind: 'approve' | 'deny', id: string): Promise<void> {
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

<section aria-labelledby="requests-title">
	<h2 id="requests-title" tabindex="-1" bind:this={heading}>
		{PRIVACY_TEXT.requests}
		{#if loaded && items.length > 0}<span class="count">{count}</span>{/if}
	</h2>
	<div class="live">
		<p class="status" role="status">{status}</p>
		<div role="alert">
			{#if error}<p class="error">{error}</p>{/if}
		</div>
	</div>
	{#if loaded && items.length === 0}
		<p class="note">{PRIVACY_TEXT.noRequests}</p>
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
						<p class="settled">{PRIVACY_TEXT.settled[row.settled]}</p>
					{:else}
						<button
							type="button"
							aria-label="{PRIVACY_TEXT.approve} {row.user.username}"
							aria-busy={row.busy ? 'true' : undefined}
							aria-disabled={locked || row.busy ? 'true' : undefined}
							onclick={() => void act('approve', row.user.id)}
						>
							{PRIVACY_TEXT.approve}
						</button>
						<button
							type="button"
							class="plain"
							aria-label="{PRIVACY_TEXT.deny} {row.user.username}"
							aria-busy={row.busy ? 'true' : undefined}
							aria-disabled={locked || row.busy ? 'true' : undefined}
							onclick={() => void act('deny', row.user.id)}
						>
							{PRIVACY_TEXT.deny}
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
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	h2:focus {
		outline: none;
	}
	.count {
		margin-inline-start: var(--space-2);
		color: var(--text-muted);
		font-size: var(--text-sm);
		font-weight: 400;
	}
	.status,
	.error,
	.note {
		margin: 0 0 var(--space-3);
		font-size: var(--text-sm);
	}
	/* The outcome of a tap is said to assistive technology and shown on the row itself, so the
	   region takes no room; a failure is a sentence that shows. */
	.live {
		margin-block-end: var(--space-2);
	}
	.status {
		position: absolute;
		inline-size: 1px;
		block-size: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}
	.live p {
		margin: 0;
	}
	.error {
		color: var(--accent);
		font-weight: 600;
	}
	.note {
		color: var(--text-muted);
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-2) 0;
		border-block-end: 1px solid var(--border);
	}
	.who {
		display: flex;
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
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: 7rem;
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--bg);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button.plain {
		border: 1px solid var(--border);
		background: var(--surface);
		color: var(--text);
	}
	button:disabled,
	button[aria-disabled='true'] {
		opacity: 0.55;
		cursor: not-allowed;
	}
	.settled {
		display: flex;
		align-items: center;
		min-block-size: var(--touch);
		margin: 0;
		color: var(--text-muted);
		font-weight: 600;
	}
</style>
