<script lang="ts">
	import { onDestroy } from 'svelte';
	import {
		VoiceError,
		VoiceSession,
		browserVoiceDeps,
		micSentence,
		deliverVoice,
		type Recorded,
		type VoiceDeps
	} from '#lib/chat/voice.ts';
	import type { Outcome } from '#lib/chat/run_guarded.ts';
	import NavIcon from './NavIcon.svelte';
	import { LEAVE } from '#lib/chat/send_scope.ts';
	import { ATTACH } from '#lib/chat/words.ts';

	// Records a voice message with the microphone. A tap on the microphone asks for it and starts;
	// the two buttons that then fill the width of the row, Cancel and Send, are sized for a thumb.
	// A refused microphone gives one plain sentence and the microphone button stays: the next tap
	// asks again. A finished recording is kept, with its row on screen, until the parent says the
	// send was accepted or the person cancels it; a send that could not start or failed leaves it
	// there with a sentence and a live Send button. Nothing is kept once the person leaves.
	type Props = {
		disabled?: boolean;
		onsend: (recorded: Recorded, signal?: AbortSignal) => Promise<Outcome>;
		deps?: (onLimit: () => void) => VoiceDeps;
	};
	let { disabled = false, onsend, deps = browserVoiceDeps }: Props = $props();

	let recording = $state(false);
	let starting = $state(false);
	let sending = $state(false);
	let held = $state.raw<Recorded | null>(null);
	let seconds = $state(0);
	let problem = $state('');
	let session: VoiceSession | null = null;
	let tick: ReturnType<typeof setInterval> | null = null;
	// Ends the wait of a send that has not started: Cancel, and the recorder going away, abort it.
	let sendStop: AbortController | null = null;

	const clock = $derived(`${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`);

	function stopTick(): void {
		if (tick) clearInterval(tick);
		tick = null;
	}

	async function start(): Promise<void> {
		if (starting || recording || held || disabled) return;
		starting = true;
		problem = '';
		const next = new VoiceSession(
			deps(() => {
				problem = ATTACH.stoppedAtLimit;
				stopTick();
			})
		);
		try {
			await next.start();
			session = next;
			recording = true;
			seconds = 0;
			tick = setInterval(() => (seconds = Math.floor(next.elapsed() / 1000)), 250);
		} catch (e) {
			problem = micSentence(e instanceof VoiceError ? e.kind : 'failed');
		} finally {
			starting = false;
		}
	}

	function cancel(): void {
		sendStop?.abort();
		sendStop = null;
		sending = false;
		stopTick();
		session?.cancel();
		session = null;
		recording = false;
		held = null;
		problem = '';
	}

	async function send(): Promise<void> {
		if (sending || !(session || held)) return;
		sending = true;
		const mine = (sendStop = new AbortController());
		stopTick();
		problem = '';
		try {
			if (session) {
				try {
					held = await session.finish();
				} catch {
					problem = ATTACH.micFailed;
					cancel();
					return;
				}
				// Cancelled while the recording was being finished: nothing is kept.
				if (mine.signal.aborted) return;
				session = null;
				recording = false;
				seconds = Math.floor(held.durationMs / 1000);
			}
			const out = await deliverVoice(held!, onsend, mine.signal);
			// Cancelled while it waited: the recording is already thrown away, say nothing more.
			if (mine.signal.aborted) return;
			if (!out.kept) held = null;
			problem = out.problem;
		} finally {
			if (sendStop === mine) {
				sendStop = null;
				sending = false;
			}
		}
	}

	onDestroy(() => {
		// Leaving ends a send that has not begun; one that has begun finishes (send_scope.ts).
		sendStop?.abort(LEAVE);
		stopTick();
		session?.cancel();
	});
</script>

{#if recording || held}
	<div class="rec" class:held={!recording} role="group" aria-label={ATTACH.recording}>
		<p class="live" role="status">
			<span class="dot" aria-hidden="true"></span>
			<span class="visually-hidden">
				{recording ? ATTACH.recording : sending ? ATTACH.sending : ATTACH.recorded}
			</span>
			<span class="time" aria-hidden="true">{clock}</span>
		</p>
		<button type="button" class="act" aria-label={ATTACH.cancelRecord} onclick={cancel}>
			Cancel
		</button>
		<button
			type="button"
			class="act go"
			aria-label={ATTACH.sendVoice}
			disabled={sending}
			onclick={send}
		>
			Send
		</button>
	</div>
{:else}
	<button
		type="button"
		class="act mic"
		aria-label={ATTACH.record}
		disabled={disabled || starting}
		onclick={start}
	>
		<NavIcon name="mic" />
	</button>
{/if}
{#if starting}
	<p class="problem" role="status">{ATTACH.micWaiting}</p>
{/if}
{#if problem}
	<p class="problem" role="alert">{problem}</p>
{/if}

<style>
	.rec {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		flex: 1 1 100%;
		min-inline-size: 0;
	}
	.live {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		margin: 0;
		min-inline-size: 4.5rem;
		font-variant-numeric: tabular-nums;
	}
	.dot {
		inline-size: 12px;
		block-size: 12px;
		border-radius: 50%;
		background: var(--accent);
	}
	@media (prefers-reduced-motion: no-preference) {
		.rec:not(.held) .dot {
			animation: pulse 1.2s ease-in-out infinite;
		}
	}
	@keyframes pulse {
		50% {
			opacity: 0.3;
		}
	}
	.act {
		flex: 1 1 0;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-3);
		border: 0;
		border-radius: 22px;
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		touch-action: manipulation;
		cursor: pointer;
	}
	.go {
		background: var(--accent);
		color: var(--on-accent);
	}
	/* Idle: an icon button of 44 px, no fill. */
	.mic {
		display: inline-grid;
		place-items: center;
		flex: none;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		background: none;
		border-radius: 50%;
	}
	.act:disabled {
		opacity: 0.6;
	}
	.act:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
	.problem {
		flex: 1 1 100%;
		margin: 0;
		color: var(--accent);
		font-size: var(--text-sm);
		overflow-wrap: anywhere;
	}
</style>
