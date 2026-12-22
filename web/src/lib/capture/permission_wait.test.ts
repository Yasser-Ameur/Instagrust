// A browser that asks the person before it opens the camera or the microphone (Firefox does)
// leaves the request pending until they answer. The screen says so, so the button does not look
// dead, and every refusal that follows ends in a sentence.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { ATTACH } from '#lib/chat/words.ts';
import { WAITING_FOR_CAMERA } from './messages.ts';
import { cameraMessage } from './messages.ts';
import { cameraProblem } from './camera.ts';
import { micFailure, micSentence } from '#lib/chat/voice.ts';

const source = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

describe('waiting for permission', () => {
	it('has a sentence for the camera and for the microphone', () => {
		expect(WAITING_FOR_CAMERA).toBe(
			'Waiting for permission. Allow the camera in your browser, or choose a file instead.'
		);
		expect(ATTACH.micWaiting).toBe('Waiting for permission. Allow the microphone in your browser.');
	});

	it('shows the camera sentence while the camera opens', () => {
		const page = source('../../routes/(app)/new/capture/+page.svelte');
		expect(page).toMatch(/phase === 'opening'[^]{0,200}WAITING_FOR_CAMERA/);
	});

	it('shows the microphone sentence while the microphone starts', () => {
		const voice = source('../components/VoiceRecorder.svelte');
		expect(voice).toMatch(/\{#if starting\}[^]{0,200}ATTACH\.micWaiting/);
	});

	it('ends every error name of getUserMedia in a sentence', () => {
		for (const name of [
			'NotFoundError',
			'NotAllowedError',
			'NotReadableError',
			'OverconstrainedError',
			'AbortError',
			'SecurityError',
			'NotSupportedError',
			'TypeError'
		]) {
			const e = Object.assign(new Error('x'), { name });
			expect(cameraMessage(cameraProblem(e)).length, name).toBeGreaterThan(10);
			expect(micSentence(micFailure(e)).length, name).toBeGreaterThan(10);
		}
	});
});
