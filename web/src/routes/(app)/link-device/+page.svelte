<script lang="ts">
	// Linking a device by code (DESIGN 4.10.9, DECISIONS Revisions 65 and 67). A browser that holds
	// the chat key and an active device scans or pastes the code a new device shows; a browser that
	// does not is the new device, and shows the code, or unlocks with the recovery key. When a
	// removed device made the chat key due for a change, the confirm step says so and offers the
	// change there, then goes on with the same link. The kit of that change lives only in this
	// page's memory, as on the devices page.
	import '#lib/auth/forms.css';
	import { onMount, tick } from 'svelte';
	import { resolve } from '$app/paths';
	import { GENERIC } from '#lib/auth/errors.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import { chatState, openChat, syncChat } from '#lib/chat/controller.svelte.ts';
	import { Chat } from '#lib/chat/conversations.ts';
	import {
		DeviceError,
		ensureDevice,
		listDevices,
		readDevice,
		rotateWhenDue,
		unlockFromEscrow
	} from '#lib/chat/device.ts';
	import {
		acceptDigits,
		createLinkOffer,
		failureSentence,
		inspectLinkCode,
		keepsAsking,
		LinkError,
		needsStartOver,
		readReveal,
		receiveLink,
		releaseHello,
		rotationIsDue,
		sayHello,
		sendLink,
		startOver,
		type LinkOffer,
		type LinkTarget
	} from '#lib/chat/history.ts';
	import { upkeepKeyPackages } from '#lib/chat/keypackages.ts';
	import { keyWarning, setKeyWarning } from '#lib/chat/own_key.svelte.ts';
	import { openStore, type ChatStore } from '#lib/chat/store.ts';
	import QrScan from '#lib/components/QrScan.svelte';
	import QrShow from '#lib/components/QrShow.svelte';
	import RecoveryKit from '#lib/components/RecoveryKit.svelte';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import { IdentityChangeError, type ChangeKit } from '#lib/identity/change.ts';
	import { identitySeed } from '#lib/identity/store.ts';
	import { passkeySupported } from '../../(auth)/passkey/webauthn.ts';
	import { listPasskeys } from '../settings/security/security.ts';
	import StepUp from '../settings/security/StepUp.svelte';
	import { stepUpOffer } from '../settings/security/stepup.ts';
	import { UnlockForm } from '../settings/devices/unlock.svelte.ts';
	import { LINK_TEXT as T, registeredWords } from './words.ts';

	const userId = $derived(me.value?.user.id ?? null);
	const supported = passkeySupported();
	let passkeys = $state(0);
	const offer = $derived(stepUpOffer(me.value ?? { has_password: false }, passkeys, supported));

	// 'scan': this browser links others. 'show': this browser is the new device.
	let mode: 'loading' | 'scan' | 'show' | 'failed' = $state('loading');
	let note = $state('');

	// ---- the new device
	let store: ChatStore | null = null;
	let chatHere: Chat | null = null;
	let current: LinkOffer | null = $state(null);
	let code = $state('');
	let stage: 'waiting' | 'adding' | 'done' | 'unlocked' | 'unfinished' | 'refused' =
		$state('waiting');
	// True once this device has been active a minute with no chats delivered.
	let stalled = $state(false);
	let removing = $state(false);
	let showFailure = $state('');
	// What a stopped comparison says, kept on the screen above the new code until new digits come:
	// the next look must not wipe it.
	let stoppedNote = $state('');
	let copied = $state('');
	let poll: ReturnType<typeof setTimeout> | undefined;
	let polling = false;
	let alive = true;
	const unlockForm = new UnlockForm();
	let keyFailure = $state('');
	// The heading over the digits this device shows: focus goes there when they appear, so a person
	// on a small screen is looking at them and a screen reader says them.
	let digitsTitle: HTMLElement | undefined = $state();
	let digitsFocused = false;

	// ---- the existing device
	let chat: Chat | null = null;
	let target: LinkTarget | null = $state(null);
	let phase: 'scan' | 'confirm' | 'sending' | 'retry' | 'done' = $state('scan');
	let retryFailure = $state('');
	let scanFailure = $state('');
	let adds: 'done' | 'waiting' = $state('done');
	let inspecting = $state(false);
	// What the confirm step says when the step before it did not go through, and whether the chat
	// key must change first (a removed device makes it due).
	let confirmFailure = $state('');
	let rotationNeeded = $state(false);
	let kit: ChangeKit | null = $state(null);
	let kitClosed: ((confirmed: boolean) => void) | null = null;
	// The comparison of the codes: the digits once the new device showed its own, whether the person
	// ticked that they match, and whether they said they do not.
	let digits = $state('');
	let agreed = $state(false);
	let different = $state(false);
	let compareFailure = $state('');
	// True when no comparison is running any more: the hello was refused, or the other device did not
	// answer in a minute. The sentence says which, and the person starts again.
	let compareStopped = $state(false);
	let comparePoll: ReturnType<typeof setTimeout> | undefined;
	// True while the server asked this account to wait (its hour of hellos is used up): "Try again"
	// is held until then, and the minutes were given in the sentence when it was refused.
	let waiting = $state(false);
	let hadWait = $state(false);
	let waitTimer: ReturnType<typeof setTimeout> | undefined;
	// The heading over the digits this device shows: they are the first thing in the view when they
	// appear, focus goes there and a screen reader says them.
	let compareHeading: HTMLElement | undefined = $state();
	let compareFocused = false;

	const io = () => ({ userId: userId ?? '' });

	$effect(() => {
		if (current?.digits && digitsTitle && !digitsFocused) {
			digitsFocused = true;
			void tick().then(() => digitsTitle?.focus());
		}
		if (!current?.digits) digitsFocused = false;
	});

	$effect(() => {
		if (digits && compareHeading && !compareFocused) {
			compareFocused = true;
			void tick().then(() => {
				compareHeading?.focus({ preventScroll: true });
				compareHeading?.scrollIntoView({ block: 'start' });
			});
		}
		if (!digits) compareFocused = false;
	});

	// A refusal that only time ends holds "Try again" for the wait the server named.
	function holdAgain(e: unknown): void {
		clearTimeout(waitTimer);
		waiting = false;
		hadWait = false;
		if (e instanceof LinkError && e.retryAfterS !== null) {
			waiting = true;
			hadWait = true;
			waitTimer = setTimeout(() => (waiting = false), e.retryAfterS * 1000);
		}
	}

	async function boot(): Promise<void> {
		if (!userId) return;
		try {
			store = await openStore(userId);
			const rec = await readDevice(store);
			const seed = await identitySeed(userId).catch(() => null);
			const hasSeed = seed !== null;
			seed?.fill(0);
			let active = false;
			if (rec?.deviceId) {
				const row = (await listDevices()).find((d) => d.id === rec.deviceId);
				active = row?.state === 'active';
			}
			if (hasSeed && active) {
				await syncChat(userId, () => keyWarning(userId));
				if (chatState.status !== 'ready') {
					note = chatState.message || T.noChat;
					mode = 'failed';
					return;
				}
				chat = openChat(userId);
				mode = 'scan';
			} else {
				mode = 'show';
				await newCode();
			}
		} catch (e) {
			note = failureSentence(e);
			mode = 'failed';
		}
	}

	async function newCode(): Promise<void> {
		if (!store) return;
		showFailure = '';
		stage = 'waiting';
		stalled = false;
		try {
			current = await createLinkOffer(store, io());
			code = current.code;
			schedule();
		} catch (e) {
			// This device was confirmed by another and holds no chat key: a link that did not finish,
			// or a page reloaded while it waited. The private key of that link is gone with the page.
			if (e instanceof LinkError && e.kind === 'already_linked') {
				code = '';
				stage = 'unfinished';
			} else showFailure = failureSentence(e);
		}
	}

	function schedule(): void {
		clearTimeout(poll);
		if (!alive) return;
		poll = setTimeout(() => void look(), 2000);
	}

	async function look(): Promise<void> {
		if (polling || !current || !store || !alive) return;
		polling = true;
		try {
			// The code of a device nobody scanned runs out and is replaced by a new one.
			if (current.seenActiveAt === null && Date.now() > current.expiresAt) {
				await newCode();
				return;
			}
			chatHere ??= await Chat.open({ userId: userId ?? '', store });
			const out = await receiveLink(store, chatHere, current, io());
			showFailure = '';
			if (out.state === 'waiting') {
				if (current.seenActiveAt !== null) stage = 'adding';
				stalled = out.stalled;
				schedule();
				return;
			}
			stalled = false;
			code = '';
			stage = 'done';
		} catch (e) {
			// The hello this device showed digits for is gone and no certificate came: the comparison
			// was stopped. A new code replaces the old one, and the sentence stays on the screen.
			if (e instanceof LinkError && e.kind === 'stopped') {
				polling = false;
				await newCode();
				stoppedNote = failureSentence(e);
				return;
			}
			showFailure = failureSentence(e);
			if (needsStartOver(e)) {
				// The transfer came, was spent and cannot be used: nothing is left to wait for, and the
				// one way on is the removal the sentence names.
				clearTimeout(poll);
				code = '';
				stage = 'refused';
			} else if (keepsAsking(e)) {
				// A request that did not get through is asked again; the sentence goes when one does.
				schedule();
			}
		} finally {
			polling = false;
		}
	}

	async function copy(): Promise<void> {
		try {
			await navigator.clipboard.writeText(code);
			copied = T.copied;
		} catch {
			copied = T.copyFailed;
		}
	}

	// Removes this unfinished device, which ends its session, and goes to sign in again.
	async function startAgain(): Promise<void> {
		if (!store || removing) return;
		removing = true;
		showFailure = '';
		try {
			clearTimeout(poll);
			await startOver(store);
			window.location.assign(resolve('/(auth)/login'));
		} catch (e) {
			showFailure = failureSentence(e);
			removing = false;
		}
	}

	async function unlock(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!userId || !store) return;
		keyFailure = '';
		const opened = await unlockForm.submit((key) =>
			unlockFromEscrow(key, { userId: userId!, store: store! })
		);
		if (!opened) return;
		try {
			const { device } = await ensureDevice(store, io());
			await upkeepKeyPackages(store, { ...io(), deviceId: device.deviceId });
			clearTimeout(poll);
			code = '';
			stage = 'unlocked';
		} catch (e) {
			keyFailure = failureSentence(e);
		}
	}

	async function inspect(text: string): Promise<void> {
		if (!chat || inspecting) return;
		inspecting = true;
		scanFailure = '';
		try {
			target = await inspectLinkCode(chat, text, io());
			// A removed device makes the chat key due for a change, and the server refuses the new
			// device until it is changed: say so now, before the step up is asked for the link.
			rotationNeeded = await rotationIsDue(userId ?? '');
			confirmFailure = rotationNeeded ? T.rotationDue : '';
			digits = '';
			agreed = false;
			different = false;
			compareFailure = '';
			compareStopped = false;
			phase = 'confirm';
			// A chat key that is due to change changes first, on this screen: the comparison starts
			// after it, so both screens compute with the key the new device will keep.
			if (!rotationNeeded) await beginComparison();
		} catch (e) {
			if (phase === 'confirm') {
				compareFailure = failureSentence(e);
				compareStopped = true;
				holdAgain(e);
			} else scanFailure = failureSentence(e);
		} finally {
			inspecting = false;
		}
	}

	// Says hello to the new device and waits for its value.
	async function beginComparison(): Promise<void> {
		if (!chat || !target) return;
		await sayHello(chat, target, io());
		watchReveal();
	}

	// Asks for the new device's value until its digits can be shown, and goes on asking, more slowly,
	// while they are on screen: the end of the comparison (the new device made a new code, or
	// another window started one) replaces them with a sentence and a way to start again. A value
	// that is not that device's ends the link with a sentence.
	function watchReveal(): void {
		clearTimeout(comparePoll);
		if (!chat || !target || !alive || different || phase !== 'confirm') return;
		comparePoll = setTimeout(
			async () => {
				try {
					digits = (await readReveal(chat!, target!, io())) ?? '';
					watchReveal();
				} catch (e) {
					compareFailure = failureSentence(e);
					if (keepsAsking(e)) watchReveal();
					else {
						digits = '';
						agreed = false;
						compareStopped = true;
					}
				}
			},
			digits ? 3000 : 1500
		);
	}

	function theyDiffer(): void {
		clearTimeout(comparePoll);
		different = true;
	}

	function ticked(): void {
		if (!target) return;
		if (agreed) acceptDigits(target);
		else target.accepted = false;
	}

	async function link(password: string | null): Promise<void> {
		if (!chat || !target) return;
		phase = 'sending';
		retryFailure = '';
		try {
			adds = (await sendLink(chat, target, { ...io(), password })).adds;
			phase = 'done';
		} catch (e) {
			// Once the new device is confirmed there is nothing to ask again: the same link is finished
			// by sending the same archive, with no new code and no password.
			if (target.certified) {
				retryFailure = failureSentence(e);
				phase = 'retry';
				return;
			}
			// Back at the confirm step, which says what went wrong. It is kept here and not thrown to
			// the prompt, which this page replaced with the linking sentence and put back.
			phase = 'confirm';
			if (e instanceof DeviceError && e.kind === 'rotation_due') {
				// A device was removed after the codes were compared: the key changes first and the
				// comparison is made again with a new code, because the digits named the old key.
				compareFailure = T.rotationLate;
				compareStopped = true;
				return;
			}
			confirmFailure = failureSentence(e);
		}
	}

	function showKit(next: ChangeKit): Promise<boolean> {
		kit = next;
		window.scrollTo(0, 0);
		return new Promise((resolve) => (kitClosed = resolve));
	}

	function kitConfirmed(): void {
		kit = null;
		kitClosed?.(true);
		kitClosed = null;
	}

	// Changes the chat key here with the step up just given, and only then starts the comparison, so
	// the digits and the identity the new device keeps are the ones after the change. Nothing was
	// sent before it: the link then goes on with the same code and asks for the step up once more.
	async function rotateFirst(password: string | null): Promise<void> {
		if (!store || !userId) return;
		try {
			const result = await rotateWhenDue(store, {
				userId,
				stepUp: async () => ({ password }),
				showKit
			});
			setKeyWarning(userId, result === 'foreign_key');
		} catch (e) {
			if (e instanceof IdentityChangeError || e instanceof DeviceError) throw e;
			throw new DeviceError('unreachable', GENERIC);
		}
		rotationNeeded = false;
		confirmFailure = '';
		try {
			await beginComparison();
		} catch (e) {
			compareFailure = failureSentence(e);
			compareStopped = true;
			holdAgain(e);
		}
	}

	// Sizes the code box to the whole code, so no part of it sits behind an inner scroll.
	function fit(node: HTMLTextAreaElement, _code: string) {
		const run = () => {
			node.style.height = 'auto';
			node.style.height = `${node.scrollHeight + 2}px`;
		};
		run();
		if (typeof ResizeObserver === 'undefined') return { update: run };
		const watch = new ResizeObserver(run);
		watch.observe(node);
		return { update: run, destroy: () => watch.disconnect() };
	}

	// "Choose another code": the hello goes back to the server, which gives it back, so honest
	// tries never use up the new device. A stop or a "They are different" calls `again` alone: those
	// stay counted.
	async function chooseAnother(): Promise<void> {
		clearTimeout(comparePoll);
		if (target?.helloAt) await releaseHello(target);
		again();
	}

	function again(): void {
		clearTimeout(comparePoll);
		clearTimeout(waitTimer);
		waiting = false;
		digits = '';
		agreed = false;
		different = false;
		compareStopped = false;
		compareFailure = '';
		target = null;
		scanFailure = '';
		confirmFailure = '';
		rotationNeeded = false;
		phase = 'scan';
	}

	onMount(() => {
		listPasskeys().then(
			(list) => (passkeys = list.length),
			() => {}
		);
		void boot();
		return () => {
			alive = false;
			clearTimeout(comparePoll);
			clearTimeout(waitTimer);
			kit = null;
			kitClosed?.(false);
			clearTimeout(poll);
			void chatHere?.close();
			store?.close();
		};
	});
</script>

<svelte:head>
	<title>{T.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if kit}
	<RecoveryKit
		username={me.value?.user.username ?? ''}
		recoveryCodes={[]}
		recoveryKey={kit.recoveryKey}
		storeFailure={kit.storeFailure}
		codesKept
		onconfirmed={kitConfirmed}
	/>
{:else}
	<SettingsBack parent={resolve('/(app)/settings/devices')} title={T.title} />
	<section class="auth link" aria-labelledby="link-title">
		{#if mode === 'loading'}
			<h1 id="link-title">{T.title}</h1>
			<p class="auth-lead" role="status">{T.loading}</p>
		{:else if mode === 'failed'}
			<h1 id="link-title">{T.title}</h1>
			<p class="auth-alert" role="alert">{note || GENERIC}</p>
			<a class="auth-link" href={resolve('/(app)/settings/devices')}>{T.devices}</a>
		{:else if mode === 'scan'}
			<h1 id="link-title">{T.scanTitle}</h1>
			{#if phase === 'scan'}
				<p class="auth-lead">{T.scanLead}</p>
				<QrScan onscan={inspect} busy={inspecting} />
				<p class="auth-alert" role="alert">{scanFailure}</p>
			{:else if phase === 'confirm' || phase === 'sending'}
				<h2>{T.confirmTitle}</h2>
				<p class="who"><span class="auth-hint">{T.confirmWho}</span> <bdi>{target?.name}</bdi></p>
				{#if target?.registeredAt}
					<p class="auth-hint">{registeredWords(target.registeredAt, Date.now())}</p>
				{/if}
				{#if target && target.pendingCount > 1}
					<p class="auth-hint warn">{T.pendingMany(target.pendingCount)}</p>
				{/if}
				<p>{T.confirmWarn}</p>
				{#if phase === 'sending'}
					<p class="auth-hint" role="status">{T.linking}</p>
				{:else if different}
					<h2>{T.differentTitle}</h2>
					<p class="auth-alert" role="alert">{T.differentNote}</p>
					<a class="auth-button" href={resolve('/(app)/settings/devices')}>{T.differentDevices}</a>
					<button type="button" class="auth-secondary" onclick={again}>{T.cancel}</button>
				{:else if compareStopped}
					<h2>{T.stoppedTitle}</h2>
					<p class="auth-alert" role="alert">{compareFailure}</p>
					<a class="auth-secondary" href={resolve('/(app)/settings/devices')}>
						{T.differentDevices}
					</a>
					<button type="button" class="auth-button" disabled={waiting} onclick={again}>
						{hadWait ? T.tryAgain : T.startAgain}
					</button>
				{:else if rotationNeeded}
					<h2>{T.rotateTitle}</h2>
					<p class="auth-hint">{T.rotateHere}</p>
					<StepUp
						{offer}
						idBase="link-rotate"
						notice={confirmFailure}
						onconfirm={rotateFirst}
						showCancel={false}
						message={(e) => (e instanceof IdentityChangeError ? e.message : failureSentence(e))}
					/>
					<button type="button" class="auth-secondary" onclick={chooseAnother}>{T.cancel}</button>
				{:else}
					<div class="compare" role="status" aria-live="polite">
						<h2 tabindex="-1" bind:this={compareHeading}>{T.compareTitle}</h2>
						{#if digits}
							<p class="auth-hint">{T.compareLead}</p>
							<p class="digits" aria-label={T.compareCode}>{digits}</p>
						{/if}
					</div>
					{#if digits}
						<label class="same">
							<input type="checkbox" bind:checked={agreed} onchange={ticked} />
							<span>{T.compareSame}</span>
						</label>
						<button type="button" class="auth-secondary" onclick={theyDiffer}>
							{T.compareDifferent}
						</button>
					{:else}
						<p class="auth-hint" role="status">{T.compareWaiting}</p>
					{/if}
					<p class="auth-alert" role="alert">{compareFailure}</p>
					<fieldset class="gate" disabled={!agreed || !digits}>
						<StepUp
							{offer}
							idBase="link-step-up"
							notice={confirmFailure}
							onconfirm={link}
							showCancel={false}
							message={(e) => (e instanceof IdentityChangeError ? e.message : failureSentence(e))}
						/>
					</fieldset>
					<button type="button" class="auth-secondary" onclick={chooseAnother}>{T.cancel}</button>
				{/if}
			{:else if phase === 'retry'}
				<p class="auth-alert" role="alert">{T.sendFailed}</p>
				<p class="auth-hint">{retryFailure}</p>
				<button type="button" class="auth-button" onclick={() => link(null)}>{T.retry}</button>
			{:else}
				<p class="auth-lead" role="status">{T.linkedDone}</p>
				{#if adds === 'waiting'}<p class="auth-hint" role="status">{T.addsWaiting}</p>{/if}
				<button type="button" class="auth-secondary" onclick={again}>{T.another}</button>
			{/if}
		{:else}
			<h1 id="link-title">{T.title}</h1>
			{#if stage === 'done'}
				<p class="auth-lead" role="status">{T.done}</p>
				<a class="auth-button" href={resolve('/(app)/chat')}>{T.openChats}</a>
			{:else if stage === 'unlocked'}
				<p class="auth-lead" role="status">{T.keyDone}</p>
				<a class="auth-button" href={resolve('/(app)/settings/backup')}>{T.restore}</a>
			{:else if stage === 'refused'}
				<p class="auth-alert" role="alert">{showFailure}</p>
				<button type="button" class="auth-button" disabled={removing} onclick={startAgain}>
					{removing ? T.startingOver : T.startOver}
				</button>
				<p class="auth-hint">{T.startOverNote}</p>
				{@render recoveryForm()}
			{:else if stage === 'unfinished'}
				<p class="auth-alert" role="alert">{T.unfinished}</p>
				<button type="button" class="auth-button" disabled={removing} onclick={startAgain}>
					{removing ? T.startingOver : T.startOver}
				</button>
				<p class="auth-hint">{T.startOverNote}</p>
				<p class="auth-alert" role="alert">{showFailure}</p>
				{@render recoveryForm()}
			{:else}
				<div class="digits-on-b" role="status" aria-live="polite">
					{#if current?.digits}
						<h2 tabindex="-1" bind:this={digitsTitle}>{T.newCompareTitle}</h2>
						<p class="digits" aria-label={T.compareCode}>{current.digits}</p>
						<p class="auth-alert">{T.newCompareNote}</p>
					{/if}
				</div>
				{#if stoppedNote && !current?.digits}
					<p class="auth-alert" role="status">{stoppedNote}</p>
				{/if}
				<p class="auth-lead">{T.showLead}</p>
				{#if code}
					<QrShow {code} label={T.qrLabel} />
					<div class="auth-field copy">
						<label for="link-code">{T.codeLabel}</label>
						<textarea id="link-code" rows="4" readonly dir="ltr" value={code} use:fit={code}
						></textarea>
						<button type="button" class="auth-secondary" onclick={copy}>{T.copy}</button>
						<p class="auth-hint" role="status">{copied}</p>
					</div>
					<p class="auth-hint warn">{T.showWarn}</p>
					<p class="auth-hint" role="status">{stage === 'adding' ? T.adding : T.waiting}</p>
					{#if stalled}
						<p class="auth-alert" role="alert">{T.stalled}</p>
						<button type="button" class="auth-secondary" disabled={removing} onclick={startAgain}>
							{removing ? T.startingOver : T.startOver}
						</button>
						<p class="auth-hint">{T.startOverNote}</p>
					{/if}
				{:else if showFailure}
					<button type="button" class="auth-button" onclick={newCode}>{T.again}</button>
				{/if}
				<p class="auth-alert" role="alert">{showFailure}</p>

				{@render recoveryForm()}
			{/if}
		{/if}
	</section>
{/if}

{#snippet recoveryForm()}
	<h2>{T.keyTitle}</h2>
	<p class="auth-hint">{T.keyLead}</p>
	<form novalidate onsubmit={unlock}>
		<div class="auth-field">
			<label for="link-recovery-key">{T.keyLabel}</label>
			<input
				id="link-recovery-key"
				type="text"
				autocomplete="off"
				autocapitalize="characters"
				autocorrect="off"
				spellcheck="false"
				enterkeyhint="done"
				dir="ltr"
				bind:value={unlockForm.key}
			/>
		</div>
		<button class="auth-button" type="submit" disabled={unlockForm.working}>
			{unlockForm.working ? T.keyBusy : T.keyGo}
		</button>
	</form>
	<p class="auth-alert" role="alert">{unlockForm.failure || keyFailure}</p>
{/snippet}

<style>
	.link {
		max-width: 40rem;
	}
	h2 {
		margin: var(--space-5) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	.who {
		overflow-wrap: anywhere;
		font-weight: 600;
	}
	.copy {
		margin-block-start: var(--space-4);
	}
	textarea {
		inline-size: 100%;
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-size: max(0.875rem, 14px);
		overflow-wrap: anywhere;
		overflow: hidden;
		resize: none;
	}
	.warn {
		margin-block: var(--space-3);
	}
	.digits {
		margin-block: var(--space-3);
		font-size: 2rem;
		font-weight: 700;
		letter-spacing: 0.12em;
		font-variant-numeric: tabular-nums;
		text-align: center;
		direction: ltr;
	}
	.compare h2 {
		scroll-margin-block-start: var(--space-4);
	}
	.digits-on-b:empty {
		display: none;
	}
	.same {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: 44px;
		margin-block: var(--space-3);
	}
	.same input {
		inline-size: 1.5rem;
		block-size: 1.5rem;
		flex: none;
	}
	.gate {
		border: 0;
		padding: 0;
		margin: 0;
		min-inline-size: 0;
	}
	.gate:disabled {
		opacity: 0.5;
	}
	a.auth-button {
		text-decoration: none;
	}
	.auth-alert:empty {
		display: none;
	}
</style>
