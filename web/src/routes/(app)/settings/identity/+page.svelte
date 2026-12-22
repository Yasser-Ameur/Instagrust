<script lang="ts">
	// The identity reset (DESIGN 4.10.2): the history loss warning, the step up with a recovery
	// code on a young session, then the new recovery kit. Opening the page also settles a rotation
	// or a reset left by an earlier visit (DECISIONS Revision 46): one the server holds shows its
	// kit here, one still waiting is sent again by the next confirm. When that resend is refused
	// and the server still stands at its base, the page offers a reset that supersedes it, from
	// the history loss warning again. The kit lives only in this page's memory, leaves the DOM
	// once confirmed, and comes back on the next visit when the page was left before that.
	import '#lib/auth/forms.css';
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import { me } from '#lib/auth/session.svelte.ts';
	import { loadMeta } from '#lib/meta.ts';
	import RecoveryKit from '#lib/components/RecoveryKit.svelte';
	import {
		IdentityChangeError,
		SENTENCES,
		settleIdentityChange,
		type ChangeKit,
		type ChangeKind,
		type SettleState
	} from '#lib/identity/change.ts';
	import { resetIdentity, sessionIsYoung } from '#lib/identity/reset.ts';
	import { setAsideIdentityChange } from '#lib/identity/change-store.ts';
	import { passkeySupported } from '../../../(auth)/passkey/webauthn.ts';
	import { listPasskeys, listSessions } from '../security/security.ts';
	import { stepUpOffer } from '../security/stepup.ts';
	import ResetFlow from './ResetFlow.svelte';
	import { EARLIER_CHANGE, RESET_DONE, ROTATE_DONE, revokedWords } from './words.ts';

	const supported = passkeySupported();
	let young: boolean | null = $state(null);
	let passkeys = $state(0);
	let settled: SettleState | null = $state(null);
	let alert: string | null = $state(null);
	let kit: ChangeKit | null = $state(null);
	let done: ChangeKit | null = $state(null);
	let kitClosed: ((confirmed: boolean) => void) | null = null;
	// The check on open failed: the record is kept, and the user may check again.
	let unchecked = $state(false);
	// The resend was refused at the base; `supersede` once the user took the offer.
	let stuck = $state(false);
	let supersede = $state(false);
	let flow = $state(0);

	const offer = $derived(stepUpOffer(me.value ?? { has_password: false }, passkeys, supported));

	function showKit(next: ChangeKit): Promise<boolean> {
		kit = next;
		window.scrollTo(0, 0);
		return new Promise((resolve) => (kitClosed = resolve));
	}

	function closeKit(confirmed: boolean): void {
		kitClosed?.(confirmed);
		kitClosed = null;
	}

	function confirmed(): void {
		done = kit;
		kit = null;
		closeKit(true);
	}

	function settle(): void {
		const userId = me.value?.user.id;
		if (!userId) return;
		alert = null;
		unchecked = false;
		settleIdentityChange({ userId, showKit }).then(
			(state) => (settled = state),
			(e) => {
				if (
					e instanceof IdentityChangeError &&
					(e.kind === 'other_user' || e.kind === 'signed_out')
				)
					alert = e.message;
				else unchecked = true;
			}
		);
	}

	function startReset(): void {
		stuck = false;
		supersede = true;
		flow += 1;
	}

	async function setAside(): Promise<void> {
		const userId = me.value?.user.id;
		if (!userId) return;
		await setAsideIdentityChange(userId).catch(() => {});
		settled = null;
		settle();
	}

	onMount(() => {
		// The hours a session must reach come from GET /meta, so it is read first.
		loadMeta()
			.then(() => listSessions())
			.then(
				(sessions) => (young = sessionIsYoung(sessions)),
				() => (young = null)
			);
		listPasskeys().then(
			(list) => (passkeys = list.length),
			() => {}
		);
		settle();
		return () => {
			kit = null;
			// Left with the kit open: the record stays, and the next visit offers the kit again.
			closeKit(false);
		};
	});

	function reset(password: string | null, recoveryCode: string | null): Promise<void> {
		const userId = me.value?.user.id;
		if (!userId) return Promise.reject(new IdentityChangeError('signed_out'));
		alert = null;
		stuck = false;
		return resetIdentity({ userId, password, recoveryCode, showKit }, supersede).then(
			() => {
				settled = null;
				supersede = false;
			},
			(e: unknown) => {
				if (e instanceof IdentityChangeError && e.kind === 'unreadable') settled = 'unreadable';
				if (e instanceof IdentityChangeError && e.stuck) stuck = true;
				throw e;
			}
		);
	}

	const kindDone = (k: ChangeKind) => (k === 'reset' ? RESET_DONE : ROTATE_DONE);
</script>

<svelte:head>
	<title>{kit ? 'Recovery kit' : 'Reset your chat identity'} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#if kit}
	{#if kit.earlier}<div class="note"><p class="auth-alert">{EARLIER_CHANGE}</p></div>{/if}
	<RecoveryKit
		username={me.value?.user.username ?? ''}
		recoveryCodes={[]}
		recoveryKey={kit.recoveryKey}
		storeFailure={kit.storeFailure}
		codesKept
		onconfirmed={confirmed}
	/>
{:else}
	<section class="auth identity" aria-labelledby="identity-title">
		<h1 id="identity-title">Reset your chat identity</h1>
		{#if done}
			<p class="auth-lead" role="status">{kindDone(done.kind)}</p>
			{#if done.revoked.length > 0}<p class="auth-alert">{revokedWords(done.revoked)}</p>{/if}
			<a class="auth-link" href={resolve('/(app)/settings/security')}>Security settings</a>
		{:else if settled === 'unreadable'}
			<p class="auth-alert" role="alert">{SENTENCES.unreadable}</p>
			<button class="auth-button" type="button" onclick={setAside}>Set it aside</button>
		{:else if unchecked}
			<p class="auth-alert" role="alert">{SENTENCES.unchecked}</p>
			<button class="auth-button" type="button" onclick={settle}>Check again</button>
		{:else}
			{#if alert}<p class="auth-alert" role="alert">{alert}</p>{/if}
			{#if stuck}
				<p class="auth-alert" role="status">{SENTENCES.stuck}</p>
				<button class="auth-button" type="button" onclick={startReset}>
					Start a reset instead
				</button>
			{:else if settled === 'waiting' && !supersede}
				<p class="auth-alert" role="status">{SENTENCES.pending}</p>
			{/if}
			{#key flow}
				<ResetFlow {young} {offer} onreset={reset} />
			{/key}
		{/if}
	</section>
{/if}

<style>
	.identity {
		max-width: 40rem;
	}
	.note {
		box-sizing: border-box;
		max-width: 40rem;
		margin: var(--space-4) auto 0;
		padding-inline: var(--gutter);
	}
</style>
