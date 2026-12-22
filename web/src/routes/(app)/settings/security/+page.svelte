<script lang="ts">
	// Security settings: passkeys (list, add, remove), the password, recovery codes, the sessions
	// and the security events (DESIGN 4.4.3). Every change of how the user signs in needs step up,
	// which StepUp.svelte asks for under the section that needs it.
	import '#lib/auth/forms.css';
	import { onMount, tick } from 'svelte';
	import { ApiFailure } from '#lib/api/client.ts';
	import type { PasskeyView, SecurityEvent, SessionView } from '#lib/api/types.ts';
	import { errorMessage } from '#lib/auth/errors.ts';
	import { PASSWORD_HINT, passwordProblem } from '#lib/auth/password.ts';
	import { me, refreshMe, setMe } from '#lib/auth/session.svelte.ts';
	import { addPasskey } from '../../../(auth)/passkey/ceremonies.ts';
	import { UNSUPPORTED } from '../../../(auth)/passkey/messages.ts';
	import { passkeySupported } from '../../../(auth)/passkey/webauthn.ts';
	import { STEP_UP_AGAIN, securityMessage, type SecurityAction } from './messages.ts';
	import {
		changePassword,
		endSession,
		listPasskeys,
		listSessions,
		newRecoveryCodes,
		removePasskey,
		securityEvents
	} from './security.ts';
	import { eventSentence, eventTime } from './events.ts';
	import StepUp from './StepUp.svelte';
	import { clearSteppedUp, stepUpOffer, steppedUpRecently } from './stepup.ts';

	type Section = 'passkeys' | 'password' | 'codes';
	type Loaded<T> = { items: T | null; failure: string };

	const supported = passkeySupported();

	let passkeys: Loaded<PasskeyView[]> = $state({ items: null, failure: '' });
	let sessions: Loaded<SessionView[]> = $state({ items: null, failure: '' });
	let events: Loaded<SecurityEvent[]> = $state({ items: null, failure: '' });
	let eventsCursor: string | null = $state(null);

	// The change waiting for step up, shown under its section.
	let pending: {
		section: Section;
		action: SecurityAction;
		run: (password: string | null) => Promise<void>;
		notice: string;
	} | null = $state(null);
	// What each section last said: a done change, or a failure.
	let said: Record<Section | 'sessions', string> = $state({
		passkeys: '',
		password: '',
		codes: '',
		sessions: ''
	});
	let busy = $state(false);

	let passkeyName = $state('');
	let newPassword = $state('');
	let currentPassword = $state('');
	let showPasswords = $state(false);
	let passwordError = $state('');
	let codes: string[] | null = $state(null);
	let copied = $state('');

	// The sections show once each list has answered, so a list that arrives does not push the
	// sections under it while the user reads or taps them.
	const ready = $derived(
		(passkeys.items !== null || !!passkeys.failure) &&
			(sessions.items !== null || !!sessions.failure) &&
			(events.items !== null || !!events.failure)
	);

	const offer = $derived(
		stepUpOffer(me.value ?? { has_password: false }, passkeys.items?.length ?? 0, supported)
	);

	function words(failure: unknown): string {
		return errorMessage('me', failure, { minAge: 0, mode: 'open' });
	}

	async function load<T>(read: () => Promise<T>, into: Loaded<T>): Promise<void> {
		into.failure = '';
		try {
			into.items = await read();
		} catch (e) {
			signedOut(e);
			into.failure = words(e);
		}
	}

	const loadPasskeys = () => load(listPasskeys, passkeys);
	const loadSessions = () => load(listSessions, sessions);
	async function loadEvents(more = false): Promise<void> {
		events.failure = '';
		try {
			const page = await securityEvents(more ? eventsCursor : null);
			events.items = more ? [...(events.items ?? []), ...page.items] : page.items;
			eventsCursor = page.next_cursor;
		} catch (e) {
			signedOut(e);
			events.failure = words(e);
		}
	}

	function loadAll(): void {
		if (passkeys.items === null) void loadPasskeys();
		if (sessions.items === null) void loadSessions();
		if (events.items === null) void loadEvents();
	}

	onMount(() => {
		loadAll();
		// A list left on a failure while offline is asked for again when the connection returns.
		const back = () => {
			if (passkeys.failure || sessions.failure || events.failure) loadAll();
		};
		addEventListener('online', back);
		return () => removeEventListener('online', back);
	});

	// A session that ended meanwhile: the signed in layout sends the user to sign in.
	function signedOut(e: unknown): void {
		if (e instanceof ApiFailure && e.code === 'unauthenticated') void refreshMe().catch(() => {});
	}

	function needsStepUp(e: unknown): boolean {
		return e instanceof ApiFailure && e.code === 'step_up_required';
	}

	// Runs a change that needs step up: at once after a recent passkey step up, otherwise once the
	// user confirmed in the prompt.
	async function guarded(
		section: Section,
		action: SecurityAction,
		run: (password: string | null) => Promise<void>
	): Promise<void> {
		said[section] = '';
		if (steppedUpRecently()) {
			busy = true;
			try {
				await run(null);
				return;
			} catch (e) {
				if (!needsStepUp(e)) {
					signedOut(e);
					said[section] = securityMessage(action, e);
					return;
				}
				clearSteppedUp();
				pending = { section, action, run, notice: STEP_UP_AGAIN };
				return;
			} finally {
				busy = false;
			}
		}
		pending = { section, action, run, notice: '' };
		await tick();
		document.getElementById('step-up-title')?.scrollIntoView({ block: 'nearest' });
	}

	async function confirmed(password: string | null): Promise<void> {
		const p = pending;
		if (!p) return;
		try {
			await p.run(password);
			pending = null;
		} catch (e) {
			if (needsStepUp(e)) clearSteppedUp();
			signedOut(e);
			throw e;
		}
	}

	function addOne(event: SubmitEvent): void {
		event.preventDefault();
		const name = passkeyName.trim();
		void guarded('passkeys', 'add', async (password) => {
			await addPasskey(name, password);
			passkeyName = '';
			said.passkeys = 'The passkey is added. You can sign in with it.';
			await loadPasskeys();
		});
	}

	function removeOne(passkey: PasskeyView): void {
		void guarded('passkeys', 'remove', async (password) => {
			try {
				await removePasskey(passkey.credential_id, password);
			} catch (e) {
				if (e instanceof ApiFailure && e.code === 'not_found') await loadPasskeys();
				throw e;
			}
			// A removal ends the step up of every session, this one's too.
			clearSteppedUp();
			said.passkeys = 'The passkey is removed, and your other sessions were signed out.';
			await Promise.all([loadPasskeys(), loadSessions()]);
		});
	}

	function passwordRule(value: string): string {
		return passwordProblem(value, 'Enter a new password.');
	}

	async function savePassword(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		said.password = '';
		const hadPassword = me.value?.has_password ?? false;
		passwordError = hadPassword && currentPassword === '' ? 'Enter your current password.' : '';
		passwordError ||= passwordRule(newPassword);
		if (passwordError) {
			await tick();
			document
				.getElementById(hadPassword && currentPassword === '' ? 'security-current' : 'security-new')
				?.focus();
			return;
		}
		const next = newPassword;
		const done = async (): Promise<void> => {
			newPassword = '';
			currentPassword = '';
			said.password = hadPassword
				? 'Your password is changed, and your other sessions were signed out.'
				: 'Your password is set, and your other sessions were signed out.';
			await Promise.all([refreshMe().catch(() => {}), loadSessions()]);
		};
		if (!hadPassword) {
			// No password to type: a passkey step up confirms it.
			void guarded('password', 'password', async (password) => {
				await changePassword(password, next);
				await done();
			});
			return;
		}
		busy = true;
		try {
			await changePassword(currentPassword, next);
			await done();
		} catch (e) {
			signedOut(e);
			said.password = securityMessage('password', e);
		} finally {
			busy = false;
		}
	}

	function regenerate(): void {
		void guarded('codes', 'codes', async (password) => {
			codes = await newRecoveryCodes(password);
			copied = '';
		});
	}

	async function copyCodes(): Promise<void> {
		try {
			await navigator.clipboard.writeText((codes ?? []).join('\n'));
			copied = 'The codes are copied. Paste them somewhere safe, such as a password manager.';
		} catch {
			copied = 'Copying did not work here. Write the codes down instead.';
		}
	}

	async function signOutSession(session: SessionView): Promise<void> {
		said.sessions = '';
		busy = true;
		try {
			await endSession(session.id);
			if (session.current) {
				setMe(null);
				return;
			}
			said.sessions = 'That session is signed out.';
		} catch (e) {
			signedOut(e);
			said.sessions = securityMessage('end-session', e);
		} finally {
			busy = false;
		}
		await loadSessions();
	}

	const when = (at: string | null): string => (at === null ? '' : eventTime(at));
</script>

<svelte:head>
	<title>Security · {__PRODUCT_NAME__}</title>
</svelte:head>

{#snippet stepUp(section: Section)}
	{#if pending?.section === section}
		<StepUp
			{offer}
			notice={pending.notice}
			onconfirm={confirmed}
			oncancel={() => (pending = null)}
			message={(e) => securityMessage(pending?.action ?? 'load', e)}
		/>
	{/if}
{/snippet}

{#snippet status(text: string)}
	<p class="said" role="status">{text}</p>
{/snippet}

{#snippet retry(failure: string, again: () => void)}
	<div role="alert">
		<p class="auth-alert">{failure}</p>
		<button class="auth-secondary" type="button" onclick={again}>Try again</button>
	</div>
{/snippet}

<section class="auth security" aria-labelledby="security-title">
	<h1 id="security-title">Security</h1>
	{#if !ready}
		<p class="auth-hint" aria-busy="true">Loading…</p>
	{:else}
		<section aria-labelledby="passkeys-title">
			<h2 id="passkeys-title">Passkeys</h2>
			<p class="auth-hint">
				A passkey signs you in with your device's screen lock or a security key, without a password.
			</p>
			{#if passkeys.failure}
				{@render retry(passkeys.failure, loadPasskeys)}
			{:else if passkeys.items === null}
				<p class="auth-hint" aria-busy="true">Loading…</p>
			{:else if passkeys.items.length === 0}
				<p>You have no passkey yet.</p>
			{:else}
				<ul class="rows">
					{#each passkeys.items as passkey (passkey.credential_id)}
						<li>
							<div class="row-text">
								<p class="row-title" dir="auto">{passkey.name || 'Unnamed passkey'}</p>
								<p class="auth-hint">Added {when(passkey.created_at)}</p>
								<p class="auth-hint">
									{passkey.last_used_at
										? `Last used ${when(passkey.last_used_at)}`
										: 'Not used yet'}
								</p>
							</div>
							<button
								class="auth-secondary"
								type="button"
								disabled={busy || pending !== null}
								aria-label={`Remove ${passkey.name || 'unnamed passkey'}`}
								onclick={() => removeOne(passkey)}
							>
								Remove
							</button>
						</li>
					{/each}
				</ul>
			{/if}
			{#if supported}
				<form novalidate onsubmit={addOne}>
					<div class="auth-field">
						<label for="security-passkey-name">Name of the new passkey (optional)</label>
						<input
							id="security-passkey-name"
							type="text"
							inputmode="text"
							autocomplete="off"
							autocapitalize="sentences"
							enterkeyhint="done"
							maxlength="64"
							dir="auto"
							aria-describedby="security-passkey-name-hint"
							bind:value={passkeyName}
						/>
						<p class="auth-hint" id="security-passkey-name-hint">
							For example, the device that keeps it. Up to 64 characters.
						</p>
					</div>
					<button class="auth-button" type="submit" disabled={busy || pending !== null}>
						Add a passkey
					</button>
				</form>
			{:else}
				<p class="auth-hint">{UNSUPPORTED} You cannot add one here.</p>
			{/if}
			{@render stepUp('passkeys')}
			{@render status(said.passkeys)}
		</section>

		<section aria-labelledby="password-title">
			<h2 id="password-title">
				{me.value?.has_password ? 'Change your password' : 'Set a password'}
			</h2>
			<p class="auth-hint">Your other sessions are signed out when you save.</p>
			<form novalidate onsubmit={savePassword}>
				{#if me.value?.has_password}
					<div class="auth-field">
						<label for="security-current">Current password</label>
						<input
							id="security-current"
							type={showPasswords ? 'text' : 'password'}
							autocomplete="current-password"
							autocapitalize="none"
							autocorrect="off"
							spellcheck="false"
							enterkeyhint="next"
							bind:value={currentPassword}
						/>
					</div>
				{/if}
				<div class="auth-field">
					<label for="security-new">New password</label>
					<div class="auth-password">
						<input
							id="security-new"
							type={showPasswords ? 'text' : 'password'}
							autocomplete="new-password"
							autocapitalize="none"
							autocorrect="off"
							spellcheck="false"
							enterkeyhint="done"
							aria-invalid={passwordError ? 'true' : undefined}
							aria-describedby="security-new-hint"
							bind:value={newPassword}
						/>
						<button
							class="auth-secondary"
							type="button"
							aria-label="Show passwords"
							aria-controls="security-new"
							aria-pressed={showPasswords ? 'true' : 'false'}
							onclick={() => (showPasswords = !showPasswords)}
						>
							Show
						</button>
					</div>
					<p class="auth-hint" id="security-new-hint">{PASSWORD_HINT}</p>
					{#if passwordError}<p class="auth-error" role="alert">{passwordError}</p>{/if}
				</div>
				<button class="auth-button" type="submit" disabled={busy || pending !== null}>
					{me.value?.has_password ? 'Change password' : 'Set password'}
				</button>
			</form>
			{@render stepUp('password')}
			{@render status(said.password)}
		</section>

		<section aria-labelledby="codes-title">
			<h2 id="codes-title">Recovery codes</h2>
			<p class="auth-hint">
				Each code sets a new password once, if you lose your way to sign in. New codes replace all
				the old ones.
			</p>
			{#if codes}
				<p class="auth-alert">
					These are your new recovery codes, shown only once. Your old codes no longer work.
				</p>
				<ol class="codes" dir="ltr">
					{#each codes as code, i (i)}<li>{code}</li>{/each}
				</ol>
				<p class="auth-hint">
					Keep them as safe as your password: anyone with one of them and your username can set a
					new password.
				</p>
				<div class="actions">
					<button class="auth-secondary" type="button" onclick={copyCodes}>Copy codes</button>
					<button class="auth-secondary" type="button" onclick={() => (codes = null)}>
						I saved them
					</button>
				</div>
				<p class="auth-hint" aria-live="polite">{copied}</p>
			{:else}
				<button
					class="auth-button"
					type="button"
					disabled={busy || pending !== null}
					onclick={regenerate}
				>
					Get new recovery codes
				</button>
			{/if}
			{@render stepUp('codes')}
			{@render status(said.codes)}
		</section>

		<section aria-labelledby="chat-devices-title">
			<h2 id="chat-devices-title">Your devices</h2>
			<p class="auth-hint">
				The browsers and phones that read your chats. Remove one you no longer use or do not
				recognise.
			</p>
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the app is served at the root (no base path); importing $app/paths here split a kit chunk off every route's first load -->
			<a class="auth-link" href="/settings/devices">See your devices</a>
		</section>

		<section aria-labelledby="link-device-title">
			<h2 id="link-device-title">Link a device</h2>
			<p class="auth-hint">
				Add a new phone or browser by scanning a code, or unlock one with your recovery key.
			</p>
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the app is served at the root (no base path) -->
			<a class="auth-link" href="/link-device">Link a new device</a>
		</section>

		<section aria-labelledby="backup-title">
			<h2 id="backup-title">Backup</h2>
			<p class="auth-hint">
				Keep an encrypted copy of your chat history that only your recovery key opens, or restore
				one on this device.
			</p>
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the app is served at the root (no base path) -->
			<a class="auth-link" href="/settings/backup">Backup and restore</a>
		</section>

		<section aria-labelledby="identity-title">
			<h2 id="identity-title">Chat identity</h2>
			<p class="auth-hint">
				If you lost every device and your recovery key, a reset gives you a new chat key. Your chat
				history is lost.
			</p>
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the app is served at the root (no base path); importing $app/paths here split a kit chunk off every route's first load -->
			<a class="auth-link" href="/settings/identity">Reset your chat identity</a>
		</section>

		<section aria-labelledby="sessions-title">
			<h2 id="sessions-title">Where you are signed in</h2>
			{#if sessions.failure}
				{@render retry(sessions.failure, loadSessions)}
			{:else if sessions.items === null}
				<p class="auth-hint" aria-busy="true">Loading…</p>
			{:else}
				<ul class="rows">
					{#each sessions.items as session (session.id)}
						<li>
							<div class="row-text">
								<p class="row-title" dir="auto">
									{session.user_agent || 'Unknown browser'}
								</p>
								{#if session.current}<p class="auth-hint"><strong>This browser</strong></p>{/if}
								<p class="auth-hint">Signed in {when(session.created_at)}</p>
								<p class="auth-hint">Last active {when(session.last_seen_at)}</p>
							</div>
							<button
								class="auth-secondary"
								type="button"
								disabled={busy}
								onclick={() => signOutSession(session)}
							>
								{session.current ? 'Sign out here' : 'Sign out'}
							</button>
						</li>
					{/each}
				</ul>
			{/if}
			{@render status(said.sessions)}
		</section>

		<section id="events" aria-labelledby="events-title">
			<h2 id="events-title">Security events</h2>
			{#if events.failure}
				{@render retry(events.failure, () => loadEvents(events.items !== null))}
			{:else if events.items === null}
				<p class="auth-hint" aria-busy="true">Loading…</p>
			{:else if events.items.length === 0}
				<p>No security events yet.</p>
			{:else}
				<ul class="events">
					{#each events.items as event, i (i)}
						<li>
							{eventSentence(event.action)}
							<time class="auth-hint" datetime={event.at}>{eventTime(event.at)}</time>
						</li>
					{/each}
				</ul>
				{#if eventsCursor}
					<button class="auth-secondary" type="button" onclick={() => loadEvents(true)}>
						Show more
					</button>
				{/if}
			{/if}
		</section>

		<section aria-labelledby="delete-title">
			<h2 id="delete-title">Delete your account</h2>
			<p class="auth-hint">
				The account is hidden at once and erased after a wait, during which you can restore it. The
				next page says what is kept.
			</p>
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the app is served at the root (no base path); importing $app/paths here split a kit chunk off every route's first load -->
			<a class="auth-link" href="/settings/delete">Delete your account</a>
		</section>
	{/if}
</section>

<style>
	.security {
		max-width: 40rem;
	}
	h2 {
		margin: var(--space-6) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	form {
		margin-block-start: var(--space-4);
	}
	.rows,
	.events {
		margin: var(--space-3) 0;
		padding: 0;
		list-style: none;
	}
	.rows li {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding: var(--space-3) 0;
		border-block-end: 1px solid var(--border);
	}
	.row-text {
		flex: 1;
		min-inline-size: 0;
		overflow-wrap: anywhere;
	}
	.row-text p {
		margin: 0;
	}
	.row-title {
		font-weight: 600;
	}
	.rows button {
		flex: none;
	}
	.events li {
		padding: var(--space-2) 0;
		border-block-end: 1px solid var(--border);
	}
	.events time {
		display: block;
	}
	.codes {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(15ch, 100%), 1fr));
		gap: var(--space-2) var(--space-4);
		padding-inline-start: 2.5em;
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: var(--text-lg);
	}
	.codes li {
		overflow-wrap: anywhere;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
		margin-block: var(--space-3);
	}
	.said {
		margin: var(--space-2) 0 0;
		font-weight: 600;
	}
	.said:empty {
		display: none;
	}
	[role='alert'] .auth-secondary {
		margin-block-end: var(--space-3);
	}
	button {
		touch-action: manipulation;
	}
</style>
