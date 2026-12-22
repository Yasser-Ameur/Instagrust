<script lang="ts">
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import '#lib/auth/forms.css';
	import { ApiFailure } from '#lib/api/client.ts';
	import { readExport, requestExport } from '#lib/account/api.ts';
	import { watchExport, type ExportShown } from '#lib/account/export_watch.ts';
	import { forgetExport, recallExport, rememberExport } from '#lib/account/remembered.ts';
	import { EXPORT_WORDS, exportFailure } from '#lib/account/words.ts';
	import { me, refreshMe } from '#lib/auth/session.svelte.ts';
	import ExportPanel from './ExportPanel.svelte';

	// Download your data (PRD R48): ask for the export, see whether it is building, ready, expired or
	// refused, and open the archive from the server's own link. The server lists no exports, so this
	// browser remembers the id it asked for.
	let shown: ExportShown = $state({ kind: 'none' });
	let failure = $state('');
	let busy = $state(false);
	let stop: (() => void) | null = null;

	function watch(id: string): void {
		stop?.();
		stop = watchExport(id, {
			read: readExport,
			onShown: (next) => {
				shown = next;
				failure = '';
				const owner = me.value?.user.id;
				if (next.kind === 'gone' && owner) forgetExport(owner);
			},
			// A failed read keeps what is shown; the next read is tried in 5 seconds.
			onFailure: (e) => {
				failure = exportFailure(e);
				if (e instanceof ApiFailure && e.code === 'unauthenticated')
					void refreshMe().catch(() => {});
			},
			visible: () => document.visibilityState === 'visible',
			onVisibility: (listener) => {
				document.addEventListener('visibilitychange', listener);
				return () => document.removeEventListener('visibilitychange', listener);
			},
			later: (fn, ms) => {
				const id = setTimeout(fn, ms);
				return () => clearTimeout(id);
			},
			now: () => performance.now()
		});
	}

	onMount(() => {
		const owner = me.value?.user.id;
		const id = owner ? recallExport(owner) : null;
		if (id) {
			shown = { kind: 'building' };
			watch(id);
		}
		return () => stop?.();
	});

	async function ask(): Promise<void> {
		if (busy) return;
		busy = true;
		failure = '';
		try {
			const made = await requestExport();
			const owner = me.value?.user.id;
			if (owner) rememberExport(owner, made.export_id);
			shown = { kind: 'building' };
			watch(made.export_id);
		} catch (e) {
			failure = exportFailure(e);
			if (e instanceof ApiFailure && e.code === 'unauthenticated') void refreshMe().catch(() => {});
			document.getElementById('export-alert')?.focus();
		} finally {
			busy = false;
		}
	}
</script>

<svelte:head>
	<title>{EXPORT_WORDS.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="auth" aria-labelledby="export-title">
	<h1 id="export-title">{EXPORT_WORDS.title}</h1>
	<p class="auth-lead">{EXPORT_WORDS.lead}</p>

	<ExportPanel {shown} {failure} {busy} onrequest={ask} />

	<p class="auth-alt">
		<a href={resolve('/legal/[page]', { page: 'privacy' })}>Privacy notice</a>
		<a href={resolve('/(app)/settings/profile')}>Back to settings</a>
	</p>
</section>

<style>
	.auth-alt {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2) var(--space-4);
	}
</style>
