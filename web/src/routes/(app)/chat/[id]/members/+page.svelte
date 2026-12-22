<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import BackLink from '#lib/feed/BackLink.svelte';
	import Avatar from '#lib/components/Avatar.svelte';
	import ConfirmDialog from '#lib/components/ConfirmDialog.svelte';
	import PeoplePicker from '#lib/components/PeoplePicker.svelte';
	import { ActionGuard } from '#lib/safety/guard.ts';
	import type { Conversation } from '#lib/api/types.ts';
	import { goneLines, nextAdmin, roster, room, type Person, type Picked } from '#lib/chat/group.ts';
	import { cleanName } from '#lib/chat/group_name.ts';
	import { threadTitle } from '#lib/chat/hidden_partner.ts';
	import {
		chatState,
		groupFailure,
		memberFailure,
		openChat,
		refusalOf,
		sentence
	} from '#lib/chat/controller.svelte.ts';
	import { GROUP, WORDS } from '#lib/chat/words.ts';

	// The members of a group: who is in, who the admin is, and what each person may do here. Any
	// member adds people and reads the security code with each member; only the admin sees Remove;
	// everyone can leave. Remove and Leave ask once and say what stays. Every change goes through
	// the chat library, which commits it under the lock of the MLS state. Any member can name the
	// group or take the name away; the name is sealed inside the group and the server never sees it.
	const id = $derived(page.params.id ?? '');
	const userId = $derived(chatState.userId ?? '');
	const guard = new ActionGuard();

	let view: Conversation | null = $state.raw(null);
	let closed = $state(false);
	let groupName: string | null = $state(null);
	let nameInput = $state('');
	let nameBad = $state(false);
	let saved = $state(false);
	let loaded = $state(false);
	let failure = $state('');
	let working = $state(false);
	let picked: Picked[] = $state([]);
	// Counts the adds that went through: the picker is made again each time, so its find box and
	// its results do not keep the last username.
	let addRound = $state(0);
	let code: { name: string; digits: string } | null = $state(null);
	let removing: { id: string; name: string } | null = $state(null);
	let leaving = $state(false);
	let opener: HTMLElement | null = $state(null);

	async function load(): Promise<void> {
		try {
			const chat = openChat(userId);
			view = await chat.view(id);
			const rec = await chat.rec(id);
			closed = !view || !!rec.closed;
			groupName = rec.name ?? null;
		} catch (e) {
			failure = sentence(e);
		}
		loaded = true;
	}
	$effect(() => {
		void chatState.version;
		void id;
		void load();
	});

	const r = $derived(view ? roster(view, userId) : null);
	const iAmAdmin = $derived(r?.admin?.me ?? false);
	const left = $derived(view ? room(view) : 0);
	const gone = $derived(view ? goneLines(view, userId) : []);
	const title = $derived(
		threadTitle({
			others: (r?.present ?? []).filter((p) => !p.me).map((p) => p.name),
			direct: false,
			closed: null,
			peerName: null,
			groupName
		})
	);
	const names = $derived(Object.fromEntries((r?.present ?? []).map((p) => [p.id, p.name])));
	const briefOf = (uid: string) => view?.members.find((m) => m.user.id === uid)?.user;

	async function act(work: () => Promise<void>, say: (e: unknown) => string): Promise<void> {
		if (!guard.begin()) return;
		working = true;
		failure = '';
		try {
			await work();
		} catch (e) {
			failure = say(e);
		} finally {
			guard.end();
			working = false;
			await load();
		}
	}

	const add = () =>
		act(
			async () => {
				if (picked.length === 0) return;
				await openChat(userId).addMembers(
					id,
					picked.map((p) => p.id)
				);
				picked = [];
				addRound += 1;
			},
			(e) => groupFailure(e, { ...names, ...Object.fromEntries(picked.map((p) => [p.id, p.name])) })
		);
	// A name the rules refuse is said on the spot and nothing is sent; an empty one takes the name
	// away. A rename that the server did not answer is kept and tried again by the library.
	async function saveName(raw: string): Promise<void> {
		const checked = cleanName(raw);
		nameBad = !checked.ok;
		saved = false;
		if (!checked.ok) {
			failure = GROUP.nameWhy(checked.reason);
			return;
		}
		await act(async () => {
			const out = await openChat(userId).rename(id, raw);
			if (out.state !== 'sent') throw new Error('rename not sent');
			saved = true;
			nameInput = '';
		}, nameFailure);
	}
	const nameFailure = (e: unknown): string =>
		e instanceof Error && e.message === 'rename not sent'
			? GROUP.nameFailed
			: refusalOf(e)?.kind === 'statement'
				? GROUP.nameStatement
				: sentence(e);
	const remove = (who: { id: string; name: string }) =>
		act(() => openChat(userId).removeMember(id, who.id), memberFailure);
	const leave = () =>
		act(async () => {
			await openChat(userId).leave(id);
			await goto(resolve('/(app)/chat'));
		}, memberFailure);
	const showCode = (p: Person) =>
		act(async () => {
			code = { name: p.name, digits: await openChat(userId).securityCode(id, p.id) };
		}, sentence);
	// "You, Admin" for the viewer who is the admin; "Waiting to accept" for an invitation.
	const tags = (p: Person): string =>
		[p.me && GROUP.you, p.admin && GROUP.admin, p.state === 'requested' && GROUP.waiting]
			.filter(Boolean)
			.join(', ');
</script>

<svelte:head><title>{GROUP.members} · {__PRODUCT_NAME__}</title></svelte:head>

<BackLink parent={resolve('/(app)/chat/[id]', { id })} />

<header class="head">
	<h1>{GROUP.members}</h1>
	{#if r}<p class="count">{r.present.length} of 64</p>{/if}
</header>
{#if r}<p class="of"><bdi>{title}</bdi></p>{/if}

<p class="problem" role="alert">{failure}</p>

{#if loaded && (!view || closed)}
	<p class="note">{GROUP.closedMembers}</p>
{:else if view && r}
	{#if code}
		<section class="card" aria-label={`Security code with ${code.name}`}>
			<p class="code">{code.digits}</p>
			<p>Compare these numbers with <bdi>{code.name}</bdi> in person or on a call.</p>
			<button type="button" onclick={() => (code = null)}>{GROUP.closeCode}</button>
		</section>
	{/if}

	<section class="rename" aria-labelledby="name-h">
		<h2 id="name-h">{GROUP.nameCurrent}</h2>
		<p class="current" aria-live="polite">
			{#if groupName}<bdi>{groupName}</bdi>{:else}{GROUP.nameNone}{/if}
			{#if saved}<span class="ok">{GROUP.nameSaved}</span>{/if}
		</p>
		<form
			onsubmit={(e) => {
				e.preventDefault();
				void saveName(nameInput);
			}}
		>
			<label for="rename-input">{GROUP.nameInput}</label>
			<input
				id="rename-input"
				type="text"
				autocomplete="off"
				enterkeyhint="done"
				aria-describedby="rename-help"
				aria-invalid={nameBad}
				disabled={working}
				oninput={() => (nameBad = false)}
				bind:value={nameInput}
			/>
			<p id="rename-help" class="note small">{GROUP.nameHelp}</p>
			<div class="buttons">
				<button type="submit" disabled={working || nameInput.trim() === ''}>
					{GROUP.nameSave}
				</button>
				{#if groupName}
					<button type="button" disabled={working} onclick={() => void saveName('')}>
						{GROUP.nameClear}
					</button>
				{/if}
			</div>
		</form>
	</section>

	<h2 id="in-group">{GROUP.membersOf}</h2>
	<ul class="people" aria-labelledby="in-group">
		{#each r.present as p (p.id)}
			{@const brief = briefOf(p.id)}
			<li class="person">
				{#if brief}<Avatar user={brief} size={40} />{/if}
				<span class="text">
					<strong><bdi>{p.name}</bdi></strong>
					<span class="tags">{tags(p)}</span>
				</span>
				<span class="buttons">
					{#if !p.me && p.state === 'accepted'}
						<button
							type="button"
							aria-label={`Security code with ${p.name}`}
							disabled={working}
							onclick={() => showCode(p)}
						>
							{GROUP.securityCode}
						</button>
					{/if}
					{#if iAmAdmin && !p.me}
						<button
							type="button"
							class="danger"
							aria-label={`Remove ${p.name} from the group`}
							disabled={working}
							onclick={(e) => {
								opener = e.currentTarget as HTMLElement;
								removing = { id: p.id, name: p.name };
							}}
						>
							{GROUP.removeButton}
						</button>
					{/if}
				</span>
			</li>
		{/each}
	</ul>
	<p class="note small">{GROUP.hiddenNote}</p>

	{#if gone.length}
		<h2>{GROUP.gone}</h2>
		<ul class="gone">
			{#each gone as line (line)}
				<li><bdi>{line}</bdi></li>
			{/each}
		</ul>
	{/if}

	<section class="add" aria-labelledby="add-h">
		<h2 id="add-h">{GROUP.addTitle}</h2>
		{#if left === 0}
			<p class="note">{GROUP.full}</p>
		{:else}
			<p class="note">{GROUP.addHelp} {GROUP.minorRule}</p>
			<form
				onsubmit={(e) => {
					e.preventDefault();
					void add();
				}}
			>
				{#key addRound}
					<PeoplePicker
						bind:picked
						room={left}
						exclude={r.present.map((p) => p.id)}
						disabled={working}
						inputId="add-search"
						heading={GROUP.toAdd}
					/>
				{/key}
				<div class="actions">
					<button type="submit" disabled={working || picked.length === 0}>{GROUP.addButton}</button>
				</div>
			</form>
		{/if}
	</section>

	<div class="leave">
		<button
			type="button"
			class="danger"
			disabled={working}
			onclick={(e) => {
				opener = e.currentTarget as HTMLElement;
				leaving = true;
			}}
		>
			{GROUP.leaveButton}
		</button>
	</div>
{:else if !loaded}
	<p class="note" role="status">{WORDS.sending}</p>
{/if}

{#if removing}
	{@const who = removing}
	<ConfirmDialog
		title={`${GROUP.removeConfirm}: ${who.name}`}
		sentence={GROUP.removeAsk(who.name)}
		action={`${GROUP.removeButton} ${who.name}`}
		{opener}
		onconfirm={() => void remove(who)}
		onclose={() => (removing = null)}
	/>
{/if}
{#if leaving && view}
	<ConfirmDialog
		title={GROUP.leaveButton}
		sentence={GROUP.leaveAsk(nextAdmin(view, userId)?.name ?? null, iAmAdmin)}
		action={GROUP.leaveConfirm}
		{opener}
		onconfirm={() => void leave()}
		onclose={() => (leaving = false)}
	/>
{/if}

<style>
	.head {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		gap: var(--space-3);
		padding: 0 var(--gutter);
	}
	h1 {
		margin: 0;
		font-size: var(--text-lg);
	}
	h2 {
		margin: var(--space-4) var(--gutter) var(--space-2);
		font-size: var(--text-base);
		color: var(--text-muted);
	}
	.count,
	.tags {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.problem {
		margin: 0;
		padding: 0 var(--gutter);
		min-block-size: 1.5em;
		color: var(--accent);
		overflow-wrap: anywhere;
	}
	.note {
		margin: 0;
		padding: var(--space-2) var(--gutter);
		color: var(--text-muted);
		overflow-wrap: anywhere;
	}
	.of {
		margin: 0;
		padding: 0 var(--gutter);
		color: var(--text-muted);
		overflow-wrap: anywhere;
	}
	.rename form {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		padding: 0 var(--gutter);
	}
	.rename .current {
		margin: 0;
		padding: 0 var(--gutter) var(--space-2);
		overflow-wrap: anywhere;
	}
	.rename .ok {
		margin-inline-start: var(--space-2);
		color: var(--text-muted);
	}
	.rename input {
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
	}
	.rename input[aria-invalid='true'] {
		border-color: var(--accent);
	}
	.rename .note {
		padding-inline: 0;
	}
	.small {
		font-size: var(--text-sm);
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	/* A row has the same shape for every person: the name beside the badge, the controls under the
	   name on a phone and beside it on a wide screen, so a long name or two buttons never squeeze
	   the name to a letter a line and 64 rows do not shift. */
	.person {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		align-items: center;
		gap: var(--space-1) var(--space-3);
		min-block-size: 4rem;
		padding: var(--space-2) var(--gutter);
		border-block-end: 1px solid var(--border);
	}
	.text {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
		overflow-wrap: anywhere;
	}
	.buttons {
		display: flex;
		flex-wrap: wrap;
		grid-column: 2;
		gap: var(--space-2);
	}
	@media (min-width: 36rem) {
		.person {
			grid-template-columns: auto minmax(0, 1fr) auto;
		}
		.buttons {
			grid-column: 3;
			grid-row: 1;
			justify-content: flex-end;
		}
	}
	.gone li {
		padding: var(--space-1) var(--gutter);
		color: var(--text-muted);
	}
	.card {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-2);
		margin: var(--space-2) var(--gutter);
		padding: var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		overflow-wrap: anywhere;
	}
	.card p {
		margin: 0;
	}
	.code {
		font-variant-numeric: tabular-nums;
		font-size: var(--text-lg);
		letter-spacing: 0.05em;
		word-spacing: 0.4em;
	}
	.add form {
		padding: 0 var(--gutter);
	}
	.actions {
		position: sticky;
		inset-block-end: var(--bar-stuck);
		padding-block: var(--space-2);
		background: var(--bg);
	}
	.leave {
		padding: var(--space-5) var(--gutter);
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
	.danger {
		border-color: var(--accent);
		color: var(--accent);
	}
	button:disabled {
		opacity: 0.6;
	}
</style>
