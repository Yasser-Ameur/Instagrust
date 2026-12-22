<script lang="ts">
	import '#lib/auth/forms.css';
	import { onDestroy, tick, untrack } from 'svelte';
	import { armUnlock } from '#lib/auth/errors.ts';
	import { CATEGORIES } from '#lib/safety/categories.ts';
	import { NoticeControl, type NoticeErrors, type NoticeFields } from '#lib/safety/notice.ts';
	import { NOTICE_TEXT, REPORT_TEXT } from '#lib/safety/sentences.ts';
	import { EXPLANATION_MAX, counter } from '#lib/safety/text.ts';

	// The public notice form of DSA Article 16 (PRD R40): works signed out. After a send the page
	// shows the status link once, with a copy button; the link is the only way to follow the
	// notice and cannot be recovered, and the page keeps it nowhere.
	const blank = (): NoticeFields => ({
		url: '',
		category: '',
		explanation: '',
		name: '',
		email: '',
		goodFaith: false
	});

	let fields = $state(blank());
	let phase = $state<'editing' | 'sending' | 'sent'>('editing');
	let errors = $state<NoticeErrors>({});
	let summary = $state('');
	let error = $state('');
	let link = $state<string | null>(null);
	let held = $state(false);
	let said = $state('');
	let heading: HTMLElement | undefined = $state();
	let linkField: HTMLInputElement | undefined = $state();
	let cancelHold = () => {};

	const control = new NoticeControl(undefined, () => {
		phase = control.phase;
		errors = { ...control.errors };
		summary = control.summary;
		error = control.error;
		link = control.link;
		if (control.waiting()) {
			held = true;
			cancelHold();
			cancelHold = armUnlock(control.holdMs(), () => {
				held = false;
				error = '';
			});
		}
		if (control.phase === 'sent') void tick().then(() => heading?.focus());
		else if (control.summary && Object.keys(control.errors).length > 0) void focusFirst();
	});
	// The control reads the form's own object, so what it sends is what the fields hold.
	control.fields = untrack(() => fields);

	onDestroy(() => cancelHold());

	const ORDER: (keyof NoticeFields)[] = [
		'url',
		'category',
		'explanation',
		'name',
		'email',
		'goodFaith'
	];

	async function focusFirst(): Promise<void> {
		await tick();
		const first = ORDER.find((k) => control.errors[k]);
		if (first) document.getElementById(`notice-${first}`)?.focus();
	}

	function submit(event: SubmitEvent): void {
		event.preventDefault();
		void control.submit();
	}

	function clear(field: keyof NoticeFields): void {
		errors = { ...errors, [field]: undefined };
	}

	async function copy(): Promise<void> {
		if (!link) return;
		try {
			await navigator.clipboard.writeText(link);
			said = NOTICE_TEXT.copied;
		} catch {
			said = NOTICE_TEXT.copyFailed;
			linkField?.select();
		}
	}

	function another(): void {
		Object.assign(fields, blank());
		control.phase = 'editing';
		control.link = null;
		phase = 'editing';
		link = null;
		said = '';
		errors = {};
		summary = '';
	}

	const illegal = CATEGORIES.filter((c) => c.illegal);
	const terms = CATEGORIES.filter((c) => !c.illegal);
	const describe = (id: string, error: string | undefined, hint?: string) =>
		[hint, error ? `${id}-error` : undefined].filter(Boolean).join(' ') || undefined;
</script>

<svelte:head>
	<title>{NOTICE_TEXT.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="auth" aria-labelledby="notice-title">
	{#if phase === 'sent'}
		<h1 id="notice-title" tabindex="-1" bind:this={heading}>{NOTICE_TEXT.received}</h1>
		{#if link}
			<p class="auth-lead">{NOTICE_TEXT.keep}</p>
			<div class="auth-field">
				<label for="notice-link">{NOTICE_TEXT.linkLabel}</label>
				<input
					id="notice-link"
					type="text"
					readonly
					dir="ltr"
					spellcheck="false"
					autocomplete="off"
					value={link}
					bind:this={linkField}
					onfocus={(e) => e.currentTarget.select()}
				/>
			</div>
			<button class="auth-button" type="button" onclick={copy}>{NOTICE_TEXT.copy}</button>
			<p class="auth-hint said" role="status">{said}</p>
			<p class="auth-hint">{NOTICE_TEXT.noEmail}</p>
		{:else}
			<p class="auth-alert" role="alert">{NOTICE_TEXT.noLink}</p>
		{/if}
		<p class="auth-alt">
			<button class="auth-secondary" type="button" onclick={another}>{NOTICE_TEXT.another}</button>
		</p>
	{:else}
		<h1 id="notice-title">{NOTICE_TEXT.title}</h1>
		<p class="auth-lead">{NOTICE_TEXT.lead}</p>
		<div id="notice-alert" role="alert">
			{#if error}<p class="auth-alert">{error}</p>{:else if summary}<p class="auth-alert">
					{summary}
				</p>{/if}
		</div>
		<form novalidate onsubmit={submit}>
			<div class="auth-field">
				<label for="notice-url">{NOTICE_TEXT.address}</label>
				<input
					id="notice-url"
					type="text"
					inputmode="url"
					autocapitalize="none"
					autocomplete="off"
					spellcheck="false"
					enterkeyhint="next"
					dir="ltr"
					aria-invalid={errors.url ? 'true' : undefined}
					aria-describedby={describe('notice-url', errors.url, 'notice-url-hint')}
					bind:value={fields.url}
					oninput={() => clear('url')}
				/>
				<p class="auth-hint" id="notice-url-hint">{NOTICE_TEXT.addressHint}</p>
				{#if errors.url}<p class="auth-error" id="notice-url-error">{errors.url}</p>{/if}
			</div>
			<div class="auth-field">
				<label for="notice-category">{NOTICE_TEXT.category}</label>
				<select
					id="notice-category"
					aria-invalid={errors.category ? 'true' : undefined}
					aria-describedby={describe('notice-category', errors.category)}
					bind:value={fields.category}
					onchange={() => clear('category')}
				>
					<option value="">{NOTICE_TEXT.choose}</option>
					<optgroup label={REPORT_TEXT.illegalGroup}>
						{#each illegal as c (c.value)}<option value={c.value}>{c.label}</option>{/each}
					</optgroup>
					<optgroup label={REPORT_TEXT.termsGroup}>
						{#each terms as c (c.value)}<option value={c.value}>{c.label}</option>{/each}
					</optgroup>
				</select>
				{#if errors.category}
					<p class="auth-error" id="notice-category-error">{errors.category}</p>
				{/if}
			</div>
			<div class="auth-field">
				<label for="notice-explanation">{NOTICE_TEXT.explanation}</label>
				<textarea
					id="notice-explanation"
					rows="5"
					dir="auto"
					autocapitalize="sentences"
					enterkeyhint="enter"
					aria-invalid={errors.explanation ? 'true' : undefined}
					aria-describedby={describe(
						'notice-explanation',
						errors.explanation,
						'notice-explanation-hint'
					)}
					bind:value={fields.explanation}
					oninput={() => clear('explanation')}></textarea>
				<p class="auth-hint" id="notice-explanation-hint">
					{NOTICE_TEXT.explanationHint}
					<span class="count">{counter(fields.explanation, EXPLANATION_MAX)}</span>
				</p>
				{#if errors.explanation}
					<p class="auth-error" id="notice-explanation-error">{errors.explanation}</p>
				{/if}
			</div>
			<div class="auth-field">
				<label for="notice-name">{NOTICE_TEXT.name}</label>
				<input
					id="notice-name"
					type="text"
					autocomplete="name"
					autocapitalize="words"
					enterkeyhint="next"
					dir="auto"
					aria-invalid={errors.name ? 'true' : undefined}
					aria-describedby={describe('notice-name', errors.name)}
					bind:value={fields.name}
					oninput={() => clear('name')}
				/>
				{#if errors.name}<p class="auth-error" id="notice-name-error">{errors.name}</p>{/if}
			</div>
			<div class="auth-field">
				<label for="notice-email">{NOTICE_TEXT.email}</label>
				<input
					id="notice-email"
					type="email"
					inputmode="email"
					autocomplete="email"
					autocapitalize="none"
					spellcheck="false"
					enterkeyhint="done"
					dir="ltr"
					aria-invalid={errors.email ? 'true' : undefined}
					aria-describedby={describe('notice-email', errors.email, 'notice-email-hint')}
					bind:value={fields.email}
					oninput={() => clear('email')}
				/>
				<p class="auth-hint" id="notice-email-hint">{NOTICE_TEXT.emailHint}</p>
				{#if errors.email}<p class="auth-error" id="notice-email-error">{errors.email}</p>{/if}
			</div>
			<div class="auth-field">
				<label class="auth-check" for="notice-goodFaith">
					<input
						id="notice-goodFaith"
						type="checkbox"
						aria-invalid={errors.goodFaith ? 'true' : undefined}
						aria-describedby={describe('notice-goodFaith', errors.goodFaith)}
						bind:checked={fields.goodFaith}
						onchange={() => clear('goodFaith')}
					/>
					<span>{NOTICE_TEXT.goodFaith}</span>
				</label>
				{#if errors.goodFaith}
					<p class="auth-error" id="notice-goodFaith-error">{errors.goodFaith}</p>
				{/if}
			</div>
			<button class="auth-button" type="submit" disabled={phase === 'sending' || held}>
				{phase === 'sending' ? NOTICE_TEXT.sending : NOTICE_TEXT.send}
			</button>
		</form>
	{/if}
</section>

<style>
	h1:focus {
		outline: none;
	}
	textarea {
		inline-size: 100%;
		min-block-size: calc(var(--touch) * 2);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		resize: vertical;
	}
	textarea[aria-invalid='true'] {
		border-color: var(--accent);
		border-width: 2px;
	}
	input[type='email'] {
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
	}
	input[type='email'][aria-invalid='true'] {
		border-color: var(--accent);
		border-width: 2px;
	}
	#notice-link {
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
	}
	.count {
		white-space: nowrap;
		font-variant-numeric: tabular-nums;
	}
	.said:empty {
		display: none;
	}
</style>
