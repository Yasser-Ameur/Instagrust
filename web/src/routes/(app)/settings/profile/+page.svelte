<script lang="ts">
	// Profile settings: the profile photo (an avatar upload, processed, then PUT /me/avatar), and
	// the display name and bio (PATCH /me), checked first by the server's own text rules. The
	// session store changes only with the server's answer, after its 200.
	import '#lib/auth/forms.css';
	import { onDestroy, onMount, tick } from 'svelte';
	import { beforeNavigate } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { ApiFailure } from '#lib/api/client.ts';
	import { armUnlock, errorMessage, retryWait } from '#lib/auth/errors.ts';
	import { me, refreshMe, updateMe } from '#lib/auth/session.svelte.ts';
	import Avatar from '#lib/components/Avatar.svelte';
	import SettingsBack from '#lib/components/SettingsBack.svelte';
	import { profileHref } from '#lib/feed/links.ts';
	import { avatarMessage, progressAnnouncement } from '#lib/media/messages.ts';
	import { normalizePhoto } from '#lib/media/normalize.ts';
	import { changeAvatar, profilePatch, refusedField, validateProfile } from '#lib/media/profile.ts';
	import { BIO_MAX, DISPLAY_NAME_MAX, codePoints } from '#lib/media/text.ts';
	import UploadProgress from '#lib/media/UploadProgress.svelte';

	const ACCEPT = 'image/jpeg,image/png,image/webp,image/heic,image/heif';
	const LEAVE =
		'Your new profile photo is still uploading. If you leave, it is not saved. Leave anyway?';
	const number = new Intl.NumberFormat('en-US');

	type AvatarPhase = 'idle' | 'preparing' | 'uploading' | 'processing';

	let checked = $state(false);
	let filled = false;
	let displayName = $state('');
	let bio = $state('');
	let errors: { display_name?: string; bio?: string } = $state({});
	let formError = $state('');
	let saving = $state(false);
	let locked = $state(false);
	let avatarPhase = $state<AvatarPhase>('idle');
	let avatarError = $state('');
	let preview: string | null = $state(null);
	let sent = $state(0);
	let total = $state(0);
	let status = $state('');
	let announced = -1;
	let controller: AbortController | null = null;
	let cancelUnlock = () => {};

	const nameCount = $derived(`${number.format(codePoints(displayName))} / ${DISPLAY_NAME_MAX}`);
	const bioCount = $derived(`${number.format(codePoints(bio))} / ${BIO_MAX}`);

	// The fields start from the signed in user once it is known, and are not overwritten after.
	$effect(() => {
		if (filled || !me.value) return;
		displayName = me.value.user.display_name;
		bio = me.value.bio;
		filled = true;
	});

	onMount(() => {
		(async () => {
			if (!me.value) await refreshMe().catch(() => {});
			checked = true;
		})();
	});

	function dropPreview(): void {
		if (preview) URL.revokeObjectURL(preview);
		preview = null;
	}

	onDestroy(() => {
		controller?.abort();
		dropPreview();
		cancelUnlock();
	});

	beforeNavigate((navigation) => {
		if (avatarPhase === 'idle') return;
		if (navigation.type === 'leave') navigation.cancel();
		else if (!confirm(LEAVE)) navigation.cancel();
		else controller?.abort();
	});

	async function focus(id: string): Promise<void> {
		await tick();
		document.getElementById(id)?.focus();
	}

	async function avatarPicked(event: Event): Promise<void> {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		input.value = '';
		if (!file) return;
		controller?.abort();
		const mine = new AbortController();
		controller = mine;
		dropPreview();
		avatarError = '';
		avatarPhase = 'preparing';
		status = 'Preparing the photo.';
		announced = -1;
		try {
			const blob = await normalizePhoto(file, { signal: mine.signal });
			mine.signal.throwIfAborted();
			preview = URL.createObjectURL(blob);
			avatarPhase = 'uploading';
			sent = 0;
			total = blob.size;
			await changeAvatar(
				blob,
				(s, t) => {
					sent = s;
					total = t;
					const a = progressAnnouncement(announced, s, t);
					announced = a.step;
					if (a.text) status = a.text;
					if (s === t) {
						avatarPhase = 'processing';
						status = 'Processing the photo.';
					}
				},
				{ signal: mine.signal }
			);
			status = 'Profile photo updated.';
		} catch (e) {
			if (controller !== mine) return;
			if (e instanceof Error && e.name === 'AbortError') status = 'Upload cancelled.';
			else {
				status = '';
				avatarError = avatarMessage(e);
				await focus('profile-avatar-alert');
			}
		} finally {
			if (controller === mine) {
				controller = null;
				avatarPhase = 'idle';
				dropPreview();
			}
		}
	}

	function cancelAvatar(): void {
		controller?.abort();
	}

	async function save(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (saving || locked || !me.value) return;
		formError = '';
		const fields = { display_name: displayName, bio };
		errors = validateProfile(fields);
		if (errors.display_name || errors.bio) {
			await focus(errors.display_name ? 'profile-display-name' : 'profile-bio');
			return;
		}
		const patch = profilePatch(me.value, fields);
		if (!patch) {
			status = 'Nothing to save: the profile is unchanged.';
			return;
		}
		saving = true;
		try {
			await updateMe(patch);
			status = 'Profile saved.';
		} catch (e) {
			const text = errorMessage('me', e, { minAge: 0, mode: 'open' });
			// A 422 about a patch of one field belongs to that field; anything else to the form.
			const field =
				e instanceof ApiFailure && e.code === 'validation_failed' ? refusedField(patch) : null;
			if (field) {
				errors = { [field]: text };
				await focus(field === 'display_name' ? 'profile-display-name' : 'profile-bio');
				return;
			}
			formError = text;
			const wait = retryWait(e);
			if (wait) {
				locked = true;
				cancelUnlock = armUnlock(wait.ms, () => {
					locked = false;
					formError = '';
				});
			}
			await focus('profile-alert');
		} finally {
			saving = false;
		}
	}

	function describedBy(hint: string, error: string | undefined, errorId: string): string {
		return error ? `${hint} ${errorId}` : hint;
	}
</script>

<svelte:head>
	<title>Edit profile · {__PRODUCT_NAME__}</title>
</svelte:head>

<!-- Back goes to the profile being edited, or home before the session is known. -->
<SettingsBack
	parent={(me.value && profileHref(me.value.user.username)) || undefined}
	title="Edit profile"
/>

<section class="auth" aria-labelledby="profile-title">
	<h1 id="profile-title">Edit profile</h1>
	<p id="profile-status" class="auth-hint status" role="status">{status}</p>

	{#if checked && !me.value}
		<p class="auth-alert">You are signed out. Sign in again.</p>
		<p class="auth-alt"><a href={resolve('/(auth)/login')}>Sign in</a></p>
	{:else}
		<section class="photo" aria-labelledby="profile-photo-title">
			<h2 id="profile-photo-title">Profile photo</h2>
			<div id="profile-avatar-alert" role="alert" tabindex="-1">
				{#if avatarError}<p class="auth-alert">{avatarError}</p>{/if}
			</div>
			<div class="photo-row">
				{#if preview}
					<!-- The wording names the photo, which the compiler's check flags. -->
					<!-- svelte-ignore a11y_img_redundant_alt -->
					<img
						class="photo-preview"
						decoding="async"
						src={preview}
						alt="Preview of your new profile photo"
					/>
				{:else if me.value}
					<Avatar user={me.value.user} size={96} />
				{/if}
				<div class="pick">
					<input
						id="profile-avatar-input"
						class="visually-hidden"
						type="file"
						accept={ACCEPT}
						onchange={avatarPicked}
					/>
					<label class="auth-secondary" for="profile-avatar-input">Change photo</label>
				</div>
			</div>
			{#if avatarPhase === 'preparing'}
				<p class="auth-hint">Preparing the photo…</p>
			{:else if avatarPhase === 'uploading'}
				<UploadProgress
					{sent}
					{total}
					label="Profile photo upload progress"
					oncancel={cancelAvatar}
				/>
			{:else if avatarPhase === 'processing'}
				<p class="auth-hint">Processing the photo…</p>
			{/if}
		</section>

		<div id="profile-alert" role="alert" tabindex="-1">
			{#if formError}<p class="auth-alert">{formError}</p>{/if}
		</div>

		<form class="auth-columns" novalidate onsubmit={save}>
			<div class="auth-field">
				<label for="profile-display-name">Display name</label>
				<input
					id="profile-display-name"
					type="text"
					autocomplete="nickname"
					autocapitalize="words"
					enterkeyhint="next"
					dir="auto"
					aria-invalid={errors.display_name ? 'true' : undefined}
					aria-describedby={describedBy(
						'profile-display-name-hint',
						errors.display_name,
						'profile-display-name-error'
					)}
					bind:value={displayName}
					oninput={() => (errors.display_name = undefined)}
				/>
				<p class="auth-hint" id="profile-display-name-hint">
					Shown beside your username. Up to {DISPLAY_NAME_MAX} characters.
					<span class="count">{nameCount}</span>
				</p>
				{#if errors.display_name}
					<p class="auth-error" id="profile-display-name-error">{errors.display_name}</p>
				{/if}
			</div>

			<div class="auth-field">
				<label for="profile-bio">Bio</label>
				<textarea
					id="profile-bio"
					dir="auto"
					autocapitalize="sentences"
					enterkeyhint="enter"
					rows="4"
					aria-invalid={errors.bio ? 'true' : undefined}
					aria-describedby={describedBy('profile-bio-hint', errors.bio, 'profile-bio-error')}
					bind:value={bio}
					oninput={() => (errors.bio = undefined)}></textarea>
				<p class="auth-hint" id="profile-bio-hint">
					One paragraph, up to {BIO_MAX} characters. <span class="count">{bioCount}</span>
				</p>
				{#if errors.bio}
					<p class="auth-error" id="profile-bio-error">{errors.bio}</p>
				{/if}
			</div>

			<button class="auth-button" type="submit" disabled={saving || locked || !me.value}>
				{saving ? 'Saving…' : 'Save'}
			</button>
		</form>
		<p class="auth-alt">
			<a href={resolve('/(app)/settings/privacy')}>Privacy</a>
			<a href={resolve('/(app)/settings/security')}>Security</a>
			<a href={resolve('/(app)/settings/export')}>Download your data</a>
		</p>
	{/if}
</section>

<style>
	.status {
		margin-block-end: var(--space-3);
	}
	.auth-alt {
		display: flex;
		flex-wrap: wrap;
		gap: 0 var(--space-4);
	}
	h2 {
		margin: 0 0 var(--space-3);
		font-size: var(--text-lg);
	}
	.photo {
		margin: 0 0 var(--space-5);
	}
	.photo-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-4);
	}
	.photo-preview {
		inline-size: 96px;
		block-size: 96px;
		border-radius: 50%;
		object-fit: cover;
	}
	.pick input:focus-visible + label {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	textarea {
		inline-size: 100%;
		min-block-size: calc(var(--touch) * 2);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		resize: vertical;
	}
	textarea[aria-invalid='true'] {
		border-color: var(--accent);
		border-width: 2px;
	}
	.count {
		white-space: nowrap;
		font-variant-numeric: tabular-nums;
	}
</style>
