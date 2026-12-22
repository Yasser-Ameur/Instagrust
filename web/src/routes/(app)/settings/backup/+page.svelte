<script lang="ts">
	// The backup (DESIGN 4.10.9, DECISIONS Revision 65, B3 to B5): turn it on with both warnings
	// acknowledged, see which device keeps it, move the role once asked, turn it off, and restore.
	import '#lib/auth/forms.css';
	import { onMount, tick, untrack } from 'svelte';
	import { resolve } from '$app/paths';
	import { me } from '#lib/auth/session.svelte.ts';
	import {
		BACKUP_WARNINGS,
		BackupError,
		addedOn,
		disableBackup,
		enableBackup,
		readBackupState,
		resumeBackup,
		takeOverBackup,
		uploadBackup,
		type BackupState
	} from '#lib/chat/backup.ts';
	import { backupChanged, backupNotice, backupStored } from '#lib/chat/backup_notice.svelte.ts';
	import { chatState, openChat, syncChat } from '#lib/chat/controller.svelte.ts';
	import type { Chat } from '#lib/chat/conversations.ts';
	import { failureSentence } from '#lib/chat/history.ts';
	import { keyWarning } from '#lib/chat/own_key.svelte.ts';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import { keptMeta, loadMeta } from '#lib/meta.ts';
	import { passkeySupported } from '../../../(auth)/passkey/webauthn.ts';
	import { listPasskeys } from '../security/security.ts';
	import StepUp from '../security/StepUp.svelte';
	import { stepUpOffer } from '../security/stepup.ts';
	import MineStatus from './MineStatus.svelte';
	import { latestOnly } from './latest.ts';
	import { restoreHere } from './restore.ts';
	import { isStoreFailure, staleFailureGone, storeFailureGone } from './stale_failure.ts';
	import { BACKUP_TEXT as T } from './words.ts';

	const userId = $derived(me.value?.user.id ?? null);
	const notice = $derived(backupNotice(userId));
	let chat: Chat | null = null;
	let ready = $state(false);
	let usable = $state(false);
	let backup: BackupState = $state({ kind: 'off' });
	let loadFailure = $state('');
	// A read of the state that finishes after a newer one began is dropped.
	const newest = latestOnly();

	let ackHistory = $state(false);
	let ackAttachments = $state(false);
	let key = $state('');
	let busy = $state(false);
	let failure = $state('');
	// The sentence in `failure` was raised for a paused backup, so it goes when the pause does.
	let failedStale = false;
	// The number of copies stored when a step that stores failed: when it moves, the copy is stored
	// after all (an answer that was lost) and the sentence goes.
	let failedStoredAt: number | null = null;
	let done = $state('');
	// The one question a step may ask before it goes on: moving the role, turning off, restoring
	// over what this device holds.
	let asking: 'move' | 'off' | 'restore' | null = $state(null);
	// Moving or removing the backup deletes the copy on the server, which needs a step up.
	const supported = passkeySupported();
	let passkeys = $state(0);
	const offer = $derived(stepUpOffer(me.value ?? { has_password: false }, passkeys, supported));
	let ask: HTMLElement | undefined = $state();
	let newKey = $state('');
	let restoreFailure = $state('');
	let restoreKey = $state('');
	let restoreDone = $state('');
	let affected = $state(0);

	async function load(): Promise<void> {
		if (!userId) return;
		loadFailure = '';
		try {
			await syncChat(userId, () => keyWarning(userId));
			if (chatState.status === 'ready') {
				chat = openChat(userId);
				usable = true;
				const read = await newest(() => readBackupState(chat!));
				if (read) backup = read.value;
			}
		} catch (e) {
			loadFailure = failureSentence(e);
		}
		ready = true;
	}

	// The answer of GET /meta, for how long the server keeps an attachment.
	let meta = $state(keptMeta());

	onMount(() => {
		void loadMeta().then((answer) => (meta = answer ?? meta));
		listPasskeys().then(
			(list) => (passkeys = list.length),
			() => {}
		);
		void load();
	});

	// The upkeep may resume, replace a copy or raise a notice while this page is open: the state is
	// read again when it says so, after a short wait so a burst of changes is one read, and never
	// while a step of this page is running (it reads the state itself when it ends).
	$effect(() => {
		void backupChanged();
		if (!untrack(() => ready && chat !== null && !busy)) return;
		const timer = setTimeout(() => void refresh(), 300);
		return () => clearTimeout(timer);
	});

	async function reread(): Promise<void> {
		if (!chat) return;
		const read = await newest(() => readBackupState(chat!));
		if (read) {
			backup = read.value;
			if (staleFailureGone(failedStale, read.value)) {
				failure = '';
				failedStale = false;
			}
			if (storeFailureGone(failedStoredAt, backupStored(userId ?? ''))) {
				failure = '';
				failedStoredAt = null;
			}
		}
	}

	async function refresh(): Promise<void> {
		if (busy) return;
		try {
			await reread();
		} catch {
			// The page keeps what it shows; the next change reads again.
		}
	}

	async function question(next: 'move' | 'off' | 'restore'): Promise<void> {
		asking = next;
		await tick();
		ask?.focus();
	}

	async function work(step: () => Promise<void>, onError?: (e: unknown) => boolean): Promise<void> {
		if (busy) return;
		busy = true;
		failure = '';
		failedStoredAt = null;
		done = '';
		try {
			await step();
		} catch (e) {
			if (!onError?.(e)) {
				failure = failureSentence(e);
				failedStale = e instanceof BackupError && e.kind === 'stale_key';
				failedStoredAt = isStoreFailure(e) ? backupStored(userId ?? '') : null;
			}
		} finally {
			busy = false;
			// What failed may have changed what is true (a takeover that removed the old copy and
			// did not register the new one): the page says what the server and the record say now.
			void refresh();
		}
	}

	const options = () => ({
		recoveryKey: key,
		acknowledged: { history: ackHistory, attachments: ackAttachments }
	});

	function turnOn(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		return work(
			async () => {
				const { replacedEarlier } = await enableBackup(chat!, options());
				key = '';
				await reread();
				if (replacedEarlier) done = T.replacedEarlier;
			},
			(e) => {
				if (e instanceof BackupError && e.kind === 'role_taken') {
					failure = e.message;
					void question('move');
					return true;
				}
				return false;
			}
		);
	}

	function move(password: string | null = null): Promise<void> {
		asking = null;
		return work(async () => {
			const { replacedEarlier } = await takeOverBackup(chat!, { ...options(), password });
			key = '';
			await reread();
			if (replacedEarlier) done = T.replacedEarlier;
		});
	}

	function backUpNow(): Promise<void> {
		return work(async () => {
			await uploadBackup(chat!);
			await reread();
			done = T.nowDone;
		});
	}

	function resume(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		return work(async () => {
			await resumeBackup(chat!, { recoveryKey: newKey });
			newKey = '';
			await reread();
			done = T.resumeDone;
		});
	}

	function turnOff(password: string | null = null): Promise<void> {
		asking = null;
		return work(async () => {
			await disableBackup(chat!, { password });
			backup = { kind: 'off' };
			done = T.offDone;
		});
	}

	async function restore(overwrite: boolean): Promise<void> {
		if (busy || !userId) return;
		busy = true;
		restoreFailure = '';
		restoreDone = '';
		affected = 0;
		asking = null;
		try {
			const out = await restoreHere(userId, restoreKey, overwrite, chat);
			restoreKey = '';
			restoreDone = `${T.restoreDone} ${T.restoreCount(out.imported)}${out.skipped ? ' ' + T.restoreSkipped(out.skipped) : ''}`;
		} catch (e) {
			if (e instanceof BackupError && e.kind === 'needs_confirm') {
				void question('restore');
			} else {
				restoreFailure = failureSentence(e);
				if (e instanceof BackupError && e.kind === 'pins_disagree') affected = e.users.length;
			}
		} finally {
			busy = false;
		}
	}

	function submitRestore(event: SubmitEvent): void {
		event.preventDefault();
		void restore(false);
	}
</script>

<svelte:head>
	<title>{T.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<SettingsBack parent={resolve('/(app)/settings/security')} title={T.title} />
<section class="auth backup" aria-labelledby="backup-title">
	<h1 id="backup-title">{T.title}</h1>
	<p class="auth-lead">{T.lead}</p>

	{#if !ready}
		<p class="auth-hint" role="status">{T.loading}</p>
	{:else}
		{#if loadFailure}<p class="auth-alert" role="alert">{loadFailure}</p>{/if}

		{#if notice && (notice.kind === 'failing' || notice.kind === 'role_lost')}<p
				class="auth-alert"
				role="alert"
			>
				{notice.text}
			</p>{/if}

		{#if !usable}
			<p class="auth-hint">{T.noChat}</p>
		{:else if backup.kind === 'off'}
			<h2>{T.enableTitle}</h2>
			<form novalidate onsubmit={turnOn}>
				<div class="auth-field">
					<p class="warning">{BACKUP_WARNINGS.history}</p>
					<label class="auth-check" for="ack-history">
						<input id="ack-history" type="checkbox" bind:checked={ackHistory} />
						<span>{T.ackHistory}</span>
					</label>
				</div>
				<div class="auth-field">
					<p class="warning">{BACKUP_WARNINGS.attachments(meta)}</p>
					<label class="auth-check" for="ack-attachments">
						<input id="ack-attachments" type="checkbox" bind:checked={ackAttachments} />
						<span>{T.ackAttachments}</span>
					</label>
				</div>
				<div class="auth-field">
					<label for="backup-key">{T.keyLabel}</label>
					<input
						id="backup-key"
						type="text"
						autocomplete="off"
						autocapitalize="characters"
						autocorrect="off"
						spellcheck="false"
						enterkeyhint="done"
						dir="ltr"
						aria-describedby="backup-key-hint"
						bind:value={key}
					/>
					<p id="backup-key-hint" class="auth-hint">{T.keyHint}</p>
				</div>
				<button class="auth-button" type="submit" disabled={busy}>
					{busy ? T.enabling : T.enable}
				</button>
			</form>
		{:else if backup.kind === 'mine'}
			<h2>{T.onTitle}</h2>
			{#if backup.stale}
				<div class="ask" role="group" aria-labelledby="paused-title">
					<h3 id="paused-title">{T.pausedTitle}</h3>
					<p>{backup.legacy ? T.pausedLegacyBody : T.pausedBody}</p>
					<form novalidate onsubmit={resume}>
						<div class="auth-field">
							<label for="resume-key">{T.resumeLabel}</label>
							<input
								id="resume-key"
								type="text"
								autocomplete="off"
								autocapitalize="characters"
								autocorrect="off"
								spellcheck="false"
								enterkeyhint="done"
								dir="ltr"
								bind:value={newKey}
							/>
						</div>
						<button class="auth-button" type="submit" disabled={busy}>
							{busy ? T.resuming : T.resume}
						</button>
					</form>
				</div>
			{/if}
			<MineStatus {backup} />
			<div class="auth-row">
				<button class="auth-secondary" type="button" disabled={busy} onclick={backUpNow}>
					{busy ? T.nowBusy : T.now}
				</button>
				<button
					class="auth-secondary"
					type="button"
					disabled={busy}
					onclick={() => question('off')}
				>
					{T.off}
				</button>
			</div>
		{:else}
			<h2>{T.onTitle}</h2>
			<p>
				<bdi>{backup.holder.name ?? '…'}</bdi>
				{#if addedOn(backup.holder.addedAt)}({addedOn(backup.holder.addedAt)}){/if}
				{T.otherLead}
			</p>
			{#if backup.predatesKit}<p class="auth-alert" role="alert">{T.otherOlder}</p>{/if}
			<button class="auth-secondary" type="button" disabled={busy} onclick={() => question('move')}>
				{T.moveTitle}
			</button>
		{/if}

		{#if asking === 'move'}
			<div class="ask" role="group" aria-labelledby="ask-title" tabindex="-1" bind:this={ask}>
				<h3 id="ask-title">{T.moveTitle}</h3>
				<p>{T.moveBody}</p>
				{#if backup.kind === 'other'}
					<p class="warning">{BACKUP_WARNINGS.history}</p>
					<label class="auth-check" for="move-ack-history">
						<input id="move-ack-history" type="checkbox" bind:checked={ackHistory} />
						<span>{T.ackHistory}</span>
					</label>
					<p class="warning">{BACKUP_WARNINGS.attachments(meta)}</p>
					<label class="auth-check" for="move-ack-attachments">
						<input id="move-ack-attachments" type="checkbox" bind:checked={ackAttachments} />
						<span>{T.ackAttachments}</span>
					</label>
					<div class="auth-field">
						<label for="move-key">{T.keyLabel}</label>
						<input
							id="move-key"
							type="text"
							autocomplete="off"
							autocapitalize="characters"
							autocorrect="off"
							spellcheck="false"
							dir="ltr"
							bind:value={key}
						/>
					</div>
				{/if}
				{#if backup.kind === 'other'}
					<StepUp
						{offer}
						idBase="move-step-up"
						onconfirm={move}
						oncancel={() => (asking = null)}
						message={failureSentence}
					/>
				{:else}
					<div class="auth-row">
						<button class="auth-secondary" type="button" onclick={() => (asking = null)}>
							{T.moveKeep}
						</button>
						<button class="auth-button" type="button" disabled={busy} onclick={() => move()}>
							{T.moveConfirm}
						</button>
					</div>
				{/if}
			</div>
		{:else if asking === 'off'}
			<div class="ask" role="group" aria-labelledby="ask-title" tabindex="-1" bind:this={ask}>
				<h3 id="ask-title">{T.offTitle}</h3>
				<p>{T.offBody}</p>
				<StepUp
					{offer}
					idBase="off-step-up"
					onconfirm={turnOff}
					oncancel={() => (asking = null)}
					message={failureSentence}
				/>
			</div>
		{/if}

		<p class="auth-alert" role="alert">{failure}</p>
		<p class="auth-hint" role="status">{done}</p>

		<h2>{T.restoreTitle}</h2>
		<p class="auth-hint">{T.restoreLead(meta)}</p>
		<form novalidate onsubmit={submitRestore}>
			<div class="auth-field">
				<label for="restore-key">{T.keyLabel}</label>
				<input
					id="restore-key"
					type="text"
					autocomplete="off"
					autocapitalize="characters"
					autocorrect="off"
					spellcheck="false"
					enterkeyhint="done"
					dir="ltr"
					bind:value={restoreKey}
				/>
			</div>
			<button class="auth-secondary" type="submit" disabled={busy}>
				{busy ? T.restoring : T.restore}
			</button>
		</form>
		{#if asking === 'restore'}
			<div class="ask" role="group" aria-labelledby="ask-title" tabindex="-1" bind:this={ask}>
				<h3 id="ask-title">{T.restoreAskTitle}</h3>
				<p>{T.restoreAskBody}</p>
				<div class="auth-row">
					<button class="auth-secondary" type="button" onclick={() => (asking = null)}>
						{T.moveKeep}
					</button>
					<button class="auth-button" type="button" disabled={busy} onclick={() => restore(true)}>
						{T.restoreAsk}
					</button>
				</div>
			</div>
		{/if}
		<p class="auth-alert" role="alert">
			{restoreFailure}{affected ? ' ' + T.people(affected) : ''}
		</p>
		<p class="auth-hint" role="status">{restoreDone}</p>
		{#if restoreDone}<a class="auth-link" href={resolve('/(app)/chat')}>{T.openChats}</a>{/if}
	{/if}
</section>

<style>
	.backup {
		max-width: 40rem;
	}
	h2 {
		margin: var(--space-5) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	h3 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	.warning {
		margin: 0;
		overflow-wrap: anywhere;
	}
	.ask {
		margin-block: var(--space-4);
		padding: var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
		overflow-wrap: anywhere;
	}
	.ask:focus-visible {
		outline-offset: 2px;
	}
	.auth-alert:empty {
		display: none;
	}
</style>
