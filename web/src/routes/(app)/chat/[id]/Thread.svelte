<script lang="ts">
	import { onDestroy, onMount, tick } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { QUOTE_LINE, asksForQuote, quoted } from '#lib/instants/quote.ts';
	import { resolve } from '$app/paths';
	import BackButton from '#lib/components/BackButton.svelte';
	import NavIcon from '#lib/components/NavIcon.svelte';
	import AttachmentBubble from '#lib/components/AttachmentBubble.svelte';
	import GroupBadge from '#lib/components/GroupBadge.svelte';
	import VoiceRecorder from '#lib/components/VoiceRecorder.svelte';
	import { Said } from '#lib/chat/attachments.ts';
	import { keepsDetails, stripPhoto } from '#lib/chat/strip_photo.ts';
	import { runGuarded, type Outcome } from '#lib/chat/run_guarded.ts';
	import { scopeSend } from '#lib/chat/send_scope.ts';
	import type { Recorded } from '#lib/chat/voice.ts';
	import { quoteLine, takeReplyQuote } from '#lib/notes/notes.ts';
	import { sendReply } from '#lib/notes/reply.ts';
	import { ActionGuard } from '#lib/safety/guard.ts';
	import { threadTitle } from '#lib/chat/hidden_partner.ts';
	import { currentTime, postTime } from '#lib/post_time.svelte.ts';
	import { chatState, openChat, refusalOf, sentence } from '#lib/chat/controller.svelte.ts';
	const MAX_TEXT = 8000;
	import type { ConvRecord, LogEntry } from '#lib/chat/conversations.ts';
	import type { Conversation } from '#lib/api/types.ts';
	import { goneEntries, headerPeople, senderName } from '#lib/chat/group.ts';
	import type { ContactChange } from '#lib/chat/warnings.ts';
	import {
		CONTACT_AFTER,
		CONTACT_CONFIRM,
		STATEMENT,
		STATEMENT_BUTTON,
		ATTACH,
		GROUP,
		WORDS,
		contactSentence
	} from '#lib/chat/words.ts';

	// One conversation. Message text is drawn as text only, in a paragraph that wraps any word and
	// isolates its own direction. Before the first message the encryption statement stands in the
	// composer's place until it is read; a contact whose key changed, and a change this device
	// refused, hold the composer until the user has read and confirmed them. The areas for
	// warnings and for a problem are reserved, so nothing below them moves when one appears.
	const SHOWN = 50;
	// A message this long after the one before gets a time of its own over it.
	const STAMP_GAP = 60 * 60 * 1000;

	// The time of a line (a rename), as the posts show theirs; a time that is not a date shows none.
	function lineTime(ts: number) {
		const date = new Date(ts);
		return Number.isNaN(date.getTime()) ? null : postTime(date.toISOString(), currentTime());
	}

	// The page keys this component to the conversation (+page.svelte), so a recording, a file
	// waiting to be sent, a notice, an upload line and a draft all end when another thread opens.
	let { id }: { id: string } = $props();
	const userId = $derived(chatState.userId ?? '');
	let entries: LogEntry[] = $state.raw([]);
	let more = $state(false);
	let count = $state(SHOWN);
	let rec = $state.raw<ConvRecord | null>(null);
	let title = $state('');
	// The conversation as the server lists it, for the names over a group's messages and the lines
	// for those who left. Null for a chat this device is no longer in.
	let view: Conversation | null = $state.raw(null);
	let direct = $state(true);
	let others: { id: string; name: string }[] = $state.raw([]);
	let changes: Record<string, ContactChange> = $state.raw({});
	let statement = $state(false);
	let request = $state(false);
	let canRestart = $state(false);
	let draft = $state('');
	// The note this message answers, shown as a line above the composer and sent as the first
	// line of the message (DESIGN 4.3.12). It lives in memory from the note's sheet to here.
	let replyQuote = $state('');
	let composer: HTMLTextAreaElement | undefined = $state();
	// Set when this thread was opened from Reply on an Instant: the first message carries the
	// quoted line "Replied to your instant", shown above the composer until it is sent.
	let quoting = $state(asksForQuote(page.url.searchParams));
	let failure = $state('');
	let unreachable = $state(false);
	let ownKey = $state(false);
	let code = $state('');
	let working = $state(false);
	let missing = $state(false);
	let former = $state(false);
	const guard = new ActionGuard();
	let end: HTMLElement | undefined = $state();
	let mediaInput: HTMLInputElement | undefined = $state();
	let fileInput: HTMLInputElement | undefined = $state();
	// The attachments being sealed and uploaded, each with its own line and its own Cancel:
	// nothing is in the chat until it is registered. A line goes when its own send settles.
	type Line = { key: number; label: string; percent: number; stop: AbortController };
	let lines: Line[] = $state.raw([]);
	let lineKey = 0;
	// A file this client cannot clean of its details waits here until the person has been told and
	// chooses to send it.
	let keep: File | null = $state.raw(null);
	// Ends every send of this conversation that has not started when the person leaves it: a
	// recording or a file waiting for the guard is thrown away, as a recording is when the screen
	// goes (DECISIONS Revision 64, A2), and never goes out later. A send that has begun finishes.
	const leaving = new AbortController();
	let alive = true;
	onDestroy(() => {
		alive = false;
		leaving.abort();
	});
	let pinned = true;

	async function load(): Promise<void> {
		// A screen that is gone reads nothing: its derived values are inert.
		if (!alive) return;
		try {
			const chat = openChat(userId);
			const t = await chat.thread(id, count);
			if (!alive) return;
			// No view and not closed here: the server answers 404 for it, as for a missing conversation.
			if (!t.view && !t.offline && !t.rec.closed) {
				missing = true;
				former = t.formerMember;
				return;
			}
			rec = t.rec;
			entries = t.entries;
			more = t.more;
			changes = t.changes;
			statement = t.statement;
			request = t.view?.my_state === 'requested';
			canRestart = t.canRestart;
			// The line for an unreachable server stands only where the saved state shows nothing else.
			unreachable = t.unreachable;
			others = headerPeople(t.view, userId);
			view = t.view;
			// A chat this device is out of keeps no view: it was direct when it kept a peer.
			direct = t.view ? t.view.is_direct : t.rec.peer !== null;
			title = threadTitle({
				others: others.map((o) => o.name),
				direct,
				closed: t.rec.closed,
				peerName: t.rec.peerName,
				groupName: t.rec.name
			});
			if (pinned) await tick().then(() => end?.scrollIntoView({ block: 'end' }));
		} catch (e) {
			failure = sentence(e);
		}
	}

	onMount(() => {
		void openChat(userId)
			.catchUp(id)
			.catch(() => {});
	});
	$effect(() => {
		void chatState.version;
		void id;
		void load();
	});
	// A reply to a note: once this conversation is known to be with the note's author, their
	// quote waits above the composer, which takes focus.
	$effect(() => {
		if (!direct || replyQuote) return;
		for (const o of others) {
			const quote = takeReplyQuote(o.id);
			if (quote) {
				replyQuote = quote;
				void tick().then(() => composer?.focus());
				break;
			}
		}
	});

	const held = $derived(others.filter((o) => changes[o.id]));
	const blockedBy = $derived(
		request
			? 'request'
			: rec?.closed
				? 'closed'
				: rec && (!rec.groupId || rec.rejoin !== 'none')
					? 'rejoining'
					: rec?.warning && !rec.warning.acked
						? 'warning'
						: held.length && !rec?.firstSent
							? 'contact'
							: statement
								? 'statement'
								: ''
	);

	// One action under the guard. A tap during another action or its quiet time is ignored, except
	// where `wait` is set: a finished voice note and a chosen file wait for the guard and then go.
	const run = (
		work: () => Promise<boolean | void>,
		wait = false,
		signal?: AbortSignal
	): Promise<Outcome> =>
		runGuarded(guard, work, {
			wait,
			signal,
			start: () => {
				working = true;
				failure = '';
				ownKey = false;
			},
			fail: (e) => {
				failure = e instanceof Said ? e.message : sentence(e);
				ownKey = refusalOf(e)?.kind === 'own_key';
			},
			end: async () => {
				if (!alive) return;
				working = false;
				await load();
			}
		});

	const send = () =>
		run(async () => {
			const written = draft.trim();
			if (!written) return;
			// A reply to an Instant adds its own first line; a reply to a note adds the note's.
			const typed = quoting ? quoted(written) : written;
			const out = await sendReply(openChat(userId), id, replyQuote, typed);
			if (out.state === 'sent' || out.state === 'unknown' || out.state === 'failed') {
				draft = '';
				replyQuote = '';
			}
			if (out.state === 'sent') quoting = false;
			pinned = true;
		});
	// Seals, uploads and sends one file or voice message; a failure before the message leaves
	// nothing in the chat and says why in the line above the composer.
	// The line above the composer, with its Cancel, shows from the tap on, also while the send waits
	// for the guard. Cancel, the recorder's Cancel and leaving the thread all end that wait; once
	// the send has begun only Cancel and `cancel` end it, and leaving does not.
	const attach = async (
		picked: File,
		label: string,
		voice?: { durationMs: number },
		cancel?: AbortSignal
	): Promise<Outcome> => {
		// Read now: after the screen is gone its derived values cannot be.
		const target = id;
		const user = userId;
		const stop = new AbortController();
		const scope = scopeSend(stop, leaving.signal, cancel);
		const line: Line = { key: ++lineKey, label, percent: 0, stop };
		lines = [...lines, line];
		try {
			return await run(
				async () => {
					scope.begin();
					// A photo is made again from its pixels first, so its Exif and GPS stay on this device.
					const file = await stripPhoto(picked);
					const mod = await openChat(user).streamModule();
					try {
						await openChat(user).sendFile(
							mod,
							target,
							{ file, voice },
							{
								signal: stop.signal,
								onProgress: (f) =>
									(lines = lines.map((l) =>
										l.key === line.key ? { ...l, percent: Math.round(f * 100) } : l
									))
							}
						);
						pinned = true;
						return true;
					} catch (e) {
						if (stop.signal.aborted) return false;
						throw e;
					}
				},
				true,
				stop.signal
			);
		} finally {
			scope.close();
			lines = lines.filter((l) => l.key !== line.key);
		}
	};
	const picking = async (e: Event) => {
		const input = e.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		input.value = '';
		if (!file) return;
		if (keepsDetails(file)) {
			keep = file;
			return;
		}
		keep = null;
		if ((await attach(file, file.name)) === 'busy') failure = ATTACH.pickBusy;
	};
	const sendKept = async () => {
		const file = keep;
		keep = null;
		if (file && (await attach(file, file.name)) === 'busy') failure = ATTACH.pickBusy;
	};
	const sendVoice = (r: Recorded, cancel?: AbortSignal) =>
		attach(
			new File([r.blob], 'voice', { type: r.mime }),
			ATTACH.voice,
			{ durationMs: r.durationMs },
			cancel
		);
	const retry = (entry: string) => run(async () => void (await openChat(userId).resend(id, entry)));
	const accept = () => run(() => openChat(userId).accept(id));
	const decline = () =>
		run(async () => {
			await openChat(userId).decline(id);
			await goto(resolve('/(app)/chat'));
		});
	const tryAgain = () => run(() => openChat(userId).tryAgain(id));
	const restart = () => run(() => openChat(userId).restartGroup(id));
	const understand = () => run(() => openChat(userId).acknowledgeStatement());
	const acknowledge = () => run(() => openChat(userId).acknowledgeWarning(id));
	const confirm = (user: string) => run(() => openChat(userId).confirmContact(user));
	const reopen = () =>
		run(async () => {
			const out = await openChat(userId).reopen(id);
			if (out.id !== id) await goto(resolve('/(app)/chat/[id]', { id: out.id }));
		});
	const showCode = () =>
		run(async () => {
			code = others[0] ? await openChat(userId).securityCode(id, others[0].id) : '';
		});

	function onscroll(): void {
		const el = document.scrollingElement;
		if (el) pinned = el.scrollHeight - el.scrollTop - el.clientHeight < 120;
	}
	function onkey(e: KeyboardEvent): void {
		// Enter sends on a keyboard; on a touch screen it adds a line, as the send button is there.
		if (
			e.key === 'Enter' &&
			!e.shiftKey &&
			!e.isComposing &&
			!matchMedia('(pointer: coarse)').matches
		) {
			e.preventDefault();
			void send();
		}
	}
	const outbox = $derived((rec?.outbox ?? []).filter((o) => !o.control));
</script>

<svelte:head><title>{title || 'Conversation'} · {__PRODUCT_NAME__}</title></svelte:head>
<svelte:window {onscroll} />

{#if missing}
	<header class="head chat-head"><BackButton parent={resolve('/(app)/chat')} /></header>
	<p class="note">{former ? WORDS.formerMember : 'This conversation is not on this device.'}</p>
{:else}
	<header class="head chat-head">
		<BackButton parent={resolve('/(app)/chat')} />
		<GroupBadge names={others.map((o) => o.name)} size={32} />
		<h1><bdi>{title}</bdi></h1>
		{#if direct && rec?.groupId && !rec.closed && others.length}
			<button type="button" class="tool" disabled={working} onclick={showCode}>
				<NavIcon name="lock" />
				<span class="visually-hidden">Security code</span>
			</button>
		{:else if !direct && view}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- an app path with a server id -->
			<a class="tool" href="/chat/{encodeURIComponent(id)}/members">
				<NavIcon name="people" />
				<span class="visually-hidden">{GROUP.members}</span>
			</a>
		{/if}
	</header>

	<div class="slot" aria-live="polite">
		<div class="band">
			{#if code}
				<section class="card">
					<p class="code">{code}</p>
					<p>Compare these numbers with <bdi>{title}</bdi> in person or on a call.</p>
					<button type="button" class="small" onclick={() => (code = '')}>Close</button>
				</section>
			{/if}
			{#if rec?.warning && !rec.warning.acked}
				<section class="card warn" role="alert">
					<p>{rec.warning.kind === 'gap' ? WORDS.gap : WORDS.refused}</p>
					<button type="button" disabled={working} onclick={acknowledge}>
						{WORDS.acknowledge}
					</button>
				</section>
			{/if}
			{#each held as o (o.id)}
				<section class="card warn" role="alert">
					<p>{contactSentence(changes[o.id].kind, o.name)}</p>
					<button type="button" disabled={working} onclick={() => confirm(o.id)}>
						{CONTACT_CONFIRM[changes[o.id].kind]}
					</button>
					<p class="after">{CONTACT_AFTER}</p>
				</section>
			{/each}
			{#if request}
				<section class="card">
					<p>
						{direct
							? 'This is a message request. Accept it to read the messages and to reply.'
							: GROUP.invited}
					</p>
					<div class="pair">
						<button type="button" disabled={working} onclick={accept}>Accept</button>
						<button type="button" disabled={working} onclick={decline}>Decline</button>
					</div>
				</section>
			{/if}
			{#if rec?.stuck && !rec.closed}
				<section class="card warn">
					{#if canRestart}
						<p>{WORDS.restartWhy}</p>
						<button type="button" disabled={working} onclick={restart}>{WORDS.restart}</button>
					{:else}
						<p>{WORDS.restartAdmin}</p>
						<button type="button" disabled={working} onclick={tryAgain}>{WORDS.tryAgain}</button>
					{/if}
				</section>
			{/if}
			{#if rec?.closed}
				<section class="card">
					<p>
						{rec.closed === 'evicted'
							? WORDS.closedEvicted
							: rec.closed === 'left'
								? WORDS.closedLeft
								: WORDS.closedDeclined}
					</p>
					{#if rec.closed !== 'declined' && rec.peer}
						<button type="button" disabled={working} onclick={reopen}>{WORDS.startAgain}</button>
					{/if}
				</section>
			{:else if rec && (!rec.groupId || rec.rejoin !== 'none')}
				<p class="status">{WORDS.rejoining}</p>
			{/if}
		</div>
	</div>

	<ol class="log">
		{#if more}
			<li class="earlier">
				<button type="button" class="small" onclick={() => ((count += SHOWN), load())}>
					Show earlier messages
				</button>
			</li>
		{/if}
		{#each request ? [] : entries as m, i (m.seq + ':' + m.id)}
			<!-- A centred time over the first message and over any message an hour after the one before. -->
			{#if i === 0 || m.ts - entries[i - 1].ts > STAMP_GAP}
				{@const at = lineTime(m.ts)}
				{#if at}<li class="stamp"><time datetime={at.datetime}>{at.title}</time></li>{/if}
			{/if}
			{#if m.kind === 'rename'}
				{@const when = lineTime(m.ts)}
				{@const who = m.own ? GROUP.you : senderName(view, m.user, rec?.known)}
				<li class="notice">
					<bdi>{m.text ? GROUP.named(who, m.text) : GROUP.unnamed(who)}</bdi>
					{#if when}<time datetime={when.datetime} title={when.title}>{when.text}</time>{/if}
				</li>
			{:else}
				<li class="msg" class:own={m.own} class:odd={m.kind !== 'text' && m.kind !== 'attachment'}>
					{#if !direct && !m.own}
						<span class="from"><bdi>{senderName(view, m.user, rec?.known)}</bdi></span>
					{/if}
					{#if m.kind === 'attachment' && m.attachment}
						<AttachmentBubble entry={m} module={() => openChat(userId).streamModule()} />
					{:else}
						<p class="body" dir="auto">
							{m.kind === 'text'
								? m.text
								: m.kind === 'unreadable'
									? WORDS.unreadable
									: m.kind === 'gap'
										? WORDS.missing
										: WORDS.unsupported}
						</p>
					{/if}
				</li>
			{/if}
		{/each}
		{#if !direct && view}
			{#each goneEntries(view, userId, rec?.goneAt) as line (line.text)}
				{@const when = line.at === null ? null : lineTime(line.at)}
				<li class="notice">
					<bdi>{line.text}</bdi>
					{#if when}<time datetime={when.datetime} title={when.title}>{when.text}</time>{/if}
				</li>
			{/each}
		{/if}
		{#each outbox as o (o.id)}
			<li class="msg own pending">
				<p class="body" dir="auto">{o.text}</p>
				{#if o.state === 'new'}
					<span class="state">{WORDS.sending}</span>
				{:else}
					<button type="button" class="state link" disabled={working} onclick={() => retry(o.id)}>
						{o.state === 'unknown' ? WORDS.maybeSent : WORDS.notSent}
					</button>
				{/if}
			</li>
		{/each}
		<li bind:this={end} class="end" aria-hidden="true"></li>
	</ol>

	<form
		class="composer"
		onsubmit={(e) => {
			e.preventDefault();
			void send();
		}}
	>
		<p class="problem" role="alert">
			{failure || (unreachable ? WORDS.unavailable : '')}
			{#if ownKey}
				<a class="fix" href={resolve('/(app)/settings/devices')}>{WORDS.openDevices}</a>
			{/if}
		</p>
		{#if blockedBy === 'request'}
			<p class="status">{WORDS.notAccepted}</p>
		{:else if blockedBy === 'statement'}
			<section class="card" aria-label="Encryption">
				<p>{STATEMENT}</p>
				<button type="button" disabled={working} onclick={understand}>{STATEMENT_BUTTON}</button>
			</section>
		{:else}
			{#if replyQuote}
				<div class="quote">
					<p dir="auto">{quoteLine(replyQuote)}</p>
					<button
						type="button"
						aria-label="Remove the quote"
						onclick={() => {
							replyQuote = '';
							composer?.focus();
						}}
					>
						Remove
					</button>
				</div>
			{/if}
			{#if quoting}<p class="instant-quote">{QUOTE_LINE}</p>{/if}
			<div class="row" class:idle={!draft.trim()}>
				<button
					type="button"
					class="round"
					disabled={working || blockedBy !== ''}
					onclick={() => mediaInput?.click()}
				>
					<NavIcon name="camera" size={20} />
					<span class="visually-hidden">{ATTACH.attachMedia}</span>
				</button>
				<label class="visually-hidden" for="draft">Message</label>
				<textarea
					id="draft"
					rows="1"
					placeholder="Message…"
					bind:this={composer}
					bind:value={draft}
					onkeydown={onkey}
					maxlength={MAX_TEXT}
					disabled={blockedBy !== ''}
					autocomplete="off"></textarea>
				<span class="tools">
					<VoiceRecorder disabled={working || blockedBy !== ''} onsend={sendVoice} />
					<button
						type="button"
						class="tool"
						disabled={working || blockedBy !== ''}
						onclick={() => fileInput?.click()}
					>
						<NavIcon name="paperclip" />
						<span class="visually-hidden">{ATTACH.attachFile}</span>
					</button>
				</span>
				<button class="send" type="submit" disabled={working || blockedBy !== '' || !draft.trim()}>
					Send
				</button>
				<input
					bind:this={mediaInput}
					type="file"
					accept="image/*,video/*"
					hidden
					tabindex="-1"
					onchange={picking}
				/>
				<input bind:this={fileInput} type="file" hidden tabindex="-1" onchange={picking} />
			</div>
			{#if keep}
				<section class="card" role="alert">
					<p>{ATTACH.keepsDetails}</p>
					<p class="body" dir="auto"><bdi>{keep.name}</bdi></p>
					<div class="pair">
						<button type="button" onclick={() => (keep = null)}>{ATTACH.cancelSend}</button>
						<button type="button" disabled={working || blockedBy !== ''} onclick={sendKept}>
							{ATTACH.sendAnyway}
						</button>
					</div>
				</section>
			{/if}
			{#each lines as u (u.key)}
				<div class="upload" role="status">
					<span class="body" dir="auto">
						{ATTACH.sending} <bdi>{u.label}</bdi>
						{u.percent}%
					</span>
					<button type="button" class="small" onclick={() => u.stop.abort()}>
						{ATTACH.cancelSend}
					</button>
				</div>
			{/each}
		{/if}
	</form>
{/if}

<style>
	/* The thread's header is the chrome the page leaves: the band and the sticky parts clear it. */
	:global(:root:has(.app.signed-in .chat-head)) {
		--header: calc(env(safe-area-inset-top) + 56px);
		--header-stuck: var(--header);
	}
	/* One 56 px header: back, the picture, the name and the one tool, a hairline under. */
	.head {
		position: sticky;
		inset-block-start: 0;
		z-index: 4;
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: calc(56px + env(safe-area-inset-top));
		padding: env(safe-area-inset-top) var(--space-1) 0;
		background: var(--bg);
		box-shadow: 0 1px 0 var(--hairline);
	}
	.head :global(.badge) {
		flex: none;
	}
	.tool {
		display: inline-grid;
		place-items: center;
		flex: none;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: none;
		color: var(--text);
		cursor: pointer;
	}
	h1 {
		flex: 1;
		margin: 0;
		min-inline-size: 0;
		overflow: hidden;
		font-size: 1rem;
		font-weight: 700;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.note,
	.status {
		margin: 0;
		padding: var(--space-3) var(--gutter);
		color: var(--text-muted);
	}
	/* The band of cards takes no room: the slot is a sticky anchor of no height under the sticky
	   header, and the band hangs from it over the list, so a card arriving moves no message
	   (a measurement showed the first message 388 px lower at 320 px when it was in the flow).
	   A tall band scrolls inside the room the screen leaves. */
	.slot {
		position: sticky;
		inset-block-start: var(--header-stuck);
		z-index: 3;
		block-size: 0;
	}
	.band {
		position: absolute;
		inset-inline: 0;
		inset-block-start: 0;
		z-index: 1;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: 0 var(--gutter);
		max-block-size: calc(100dvh - var(--chrome-block) - var(--space-3));
		overflow-y: auto;
		overscroll-behavior: contain;
	}
	.band .status {
		background: var(--bg);
	}
	.card {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-2);
		padding: var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		overflow-wrap: anywhere;
	}
	.card p {
		margin: 0;
	}
	.warn {
		border-color: var(--accent);
	}
	.after {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.code {
		font-variant-numeric: tabular-nums;
		font-size: var(--text-lg);
		letter-spacing: 0.05em;
		word-spacing: 0.4em;
	}
	.log {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		margin: 0;
		padding: var(--space-2) var(--gutter);
		list-style: none;
		min-block-size: 40vh;
	}
	/* Bubbles: 18 px corners, the viewer's on the accent, the others on a neutral surface. Bubbles
	   in a row join: the corner on the joined side tightens and the gap closes. */
	.msg {
		align-self: flex-start;
		max-inline-size: min(78%, 28rem);
		padding: var(--space-2) var(--space-3);
		border-radius: 18px;
		background: var(--placeholder);
		color: var(--text);
	}
	.msg.own {
		align-self: flex-end;
		background: var(--bubble-own);
		color: var(--on-bubble-own);
	}
	.msg:not(.own):has(+ .msg:not(.own)) {
		border-end-start-radius: 4px;
	}
	.msg:not(.own) + .msg:not(.own) {
		border-start-start-radius: 4px;
		margin-block-start: -6px;
	}
	.msg.own:has(+ .msg.own) {
		border-end-end-radius: 4px;
	}
	.msg.own + .msg.own {
		border-start-end-radius: 4px;
		margin-block-start: -6px;
	}
	.stamp {
		align-self: center;
		padding-block: var(--space-2);
		color: var(--text-muted);
		font-size: var(--text-meta);
	}
	.msg.odd .body {
		opacity: 0.8;
		font-style: italic;
	}
	.body {
		margin: 0;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
		word-break: break-word;
		unicode-bidi: isolate;
	}
	.state {
		display: block;
		color: inherit;
		opacity: 0.85;
		font-size: var(--text-sm);
	}
	.link {
		min-block-size: var(--touch);
		padding: 0;
		border: 0;
		background: none;
		text-align: start;
		text-decoration: underline;
		color: inherit;
		font: inherit;
		font-size: var(--text-sm);
		cursor: pointer;
	}
	.earlier {
		align-self: center;
	}
	.from {
		display: block;
		color: var(--text-muted);
		font-size: var(--text-sm);
		font-weight: 600;
		overflow-wrap: anywhere;
	}
	.notice time {
		margin-inline-start: var(--space-2);
	}
	.notice {
		align-self: center;
		color: var(--text-muted);
		font-size: var(--text-sm);
		text-align: center;
		overflow-wrap: anywhere;
	}
	.end {
		block-size: 1px;
	}
	.quote {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
		padding: var(--space-1) var(--space-2);
		border-inline-start: 3px solid var(--accent);
		background: var(--surface);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.quote p {
		flex: 1;
		min-inline-size: 0;
		margin: 0;
		overflow-wrap: anywhere;
	}
	/* The composer sits above the phone bar, and at the bottom of the screen while the bar steps
	   aside for the keyboard. */
	.composer {
		position: sticky;
		inset-block-end: var(--bar-stuck);
		z-index: 2;
		padding: var(--space-2) var(--gutter) var(--space-2);
		background: var(--bg);
	}
	:global(:root:has(.bar.aside)) .composer {
		inset-block-end: 0;
	}
	.problem {
		margin: 0 0 var(--space-1);
		min-block-size: 1.5em;
		color: var(--accent);
		font-size: var(--text-sm);
		overflow-wrap: anywhere;
	}
	.fix {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		color: var(--accent);
	}
	/* One pill, at least 44 px tall: the attach button at the start, the field, then either the
	   voice and file buttons (an empty draft) or Send (a draft with text). */
	.row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0;
		min-block-size: var(--touch);
		padding: 0 6px;
		border-radius: 22px;
		background: var(--placeholder);
	}
	.row:focus-within {
		box-shadow: inset 0 0 0 1px var(--text-muted);
	}
	/* The button is 44 px square, the hit area, with no radius of its own; the circle people see is
	   32 px, drawn behind the icon. The margin at the start spends the padding of the row, so the
	   circle keeps its place; at the end there is none, and the field begins where the box ends. */
	.round {
		display: inline-grid;
		place-items: center;
		flex: none;
		inline-size: var(--touch);
		block-size: var(--touch);
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		margin-inline: -6px 0;
		padding: 0;
		border-radius: 0;
		background: none;
		color: var(--on-accent);
		position: relative;
		isolation: isolate;
	}
	.round::before {
		content: '';
		position: absolute;
		inset: 6px;
		z-index: -1;
		border-radius: 50%;
		background: var(--accent);
	}
	.tools {
		display: inline-flex;
		flex-wrap: wrap;
		align-items: center;
		flex: none;
	}
	.row:has(:global(.rec)) .tools {
		flex: 1;
	}
	.row:not(.idle) .tools {
		display: none;
	}
	.row:has(:global(.rec)) > :not(.tools) {
		display: none;
	}
	.row:has(:global(.rec)) .tool {
		display: none;
	}
	/* The field: no edge of its own, the pill holds it; focus shows by the pill's inset edge. */
	.instant-quote {
		margin: 0 var(--gutter) var(--space-1);
		padding-inline-start: var(--space-3);
		border-inline-start: 3px solid var(--border);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	textarea {
		flex: 1;
		min-inline-size: 0;
		min-block-size: var(--touch);
		max-block-size: 8rem;
		padding: 10px var(--space-2);
		border: 0;
		background: transparent;
		color: var(--text);
		font: inherit;
		font-size: max(1rem, 16px);
		resize: none;
		field-sizing: content;
	}
	textarea:focus-visible {
		outline: none;
	}
	textarea::placeholder {
		color: var(--text-muted);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		border-radius: 22px;
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	.send {
		padding: 0 var(--space-3);
		background: none;
		color: var(--accent);
		font-size: var(--text-chrome);
		font-weight: 700;
	}
	.row :is(.tool, .round) {
		min-block-size: 0;
	}
	.row .tool {
		inline-size: var(--touch);
		block-size: var(--touch);
		min-block-size: var(--touch);
		background: none;
	}
	.row.idle .send {
		display: none;
	}
	.pair {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	/* One row under the field, wrapping on a narrow screen; the recorder takes a whole line while
	   it records, so Cancel and Send are wide enough for a thumb. */
	.upload {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		margin-block-start: var(--space-2);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	button.small {
		padding: 0 var(--space-3);
	}
	/* The Cancel of an upload line is a target of 44 px both ways, with room round its word. */
	.upload button.small {
		flex: none;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding-inline: var(--space-4);
	}
	button:disabled {
		opacity: 0.6;
	}
</style>
