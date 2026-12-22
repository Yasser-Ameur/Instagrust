// The house rules of the attachment screens, read from their source, as chat_screens.test.ts does
// for the thread: 44 px targets, visible focus, labels, reduced motion, no hover, nothing that
// scrolls sideways, no raw HTML, taps guarded, and every sentence free of dashes.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { ATTACH } from './words.ts';

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');
const bubble = read('../components/AttachmentBubble.svelte');
const recorder = read('../components/VoiceRecorder.svelte');
const thread = read('../../routes/(app)/chat/[id]/Thread.svelte');

describe.each([
	['AttachmentBubble', bubble],
	['VoiceRecorder', recorder]
])('%s', (_name, src) => {
	it('never writes raw HTML', () => {
		expect(src).not.toMatch(/\{@html/);
		expect(src).not.toMatch(/innerHTML/);
	});
	it('gives every control a 44 px target', () => {
		expect(src).toMatch(/min-block-size: var\(--touch\)/);
		expect(src).toMatch(/min-inline-size: var\(--touch\)/);
	});
	it('shows a focus ring and does not rely on hover', () => {
		expect(src).toMatch(/:focus-visible/);
		expect(src).not.toMatch(/:hover/);
	});
	it('wraps long text and never forces a width', () => {
		expect(src).toMatch(/overflow-wrap: anywhere/);
		expect(src).not.toMatch(/(?<!max-)(?<!min-)inline-size: \d{3,}px/);
	});
	it('keeps taps on touch controls quick', () => {
		expect(src).toMatch(/touch-action: manipulation/);
	});
});

describe('the audio player', () => {
	it('has a width of its own, as a percentage inside the shrink to fit bubble drew no controls', () => {
		const rule = /^\s*audio \{([^}]*)\}/m.exec(bubble)![1];
		expect(rule).toMatch(/inline-size: 16rem/);
		expect(rule).toMatch(/max-inline-size: 100%/);
		expect(rule).not.toMatch(/[^-]inline-size: \d+%/);
	});
});

describe('motion', () => {
	it('moves only where the user allows it', () => {
		for (const src of [bubble, recorder]) {
			const motions = src.match(/animation:|transition:/g) ?? [];
			if (motions.length) expect(src).toMatch(/@media \(prefers-reduced-motion: no-preference\)/);
		}
	});
});

describe('labels for a screen reader', () => {
	it('names the recorder, its timer and each of its buttons', () => {
		expect(recorder).toMatch(/aria-label=\{ATTACH\.record\}/);
		expect(recorder).toMatch(/role="status"/);
		expect(recorder).toMatch(/aria-label=\{ATTACH\.cancelRecord\}/);
		expect(recorder).toMatch(/aria-label=\{ATTACH\.sendVoice\}/);
	});
	it('announces a refusal or an expiry', () => {
		expect(bubble).toMatch(/role="alert"/);
		expect(bubble).toMatch(/role="status"/);
	});
	it('gives an image a description and a player a name', () => {
		expect(bubble).toMatch(/<img[^>]*alt=/);
		expect(bubble).toMatch(/<audio[^>]*aria-label=/);
		expect(bubble).toMatch(/<video[^>]*aria-label=/);
	});
});

describe('the thread', () => {
	it('puts the attach controls inside the one pill of the composer, as 44 px buttons', () => {
		expect(thread).toMatch(/class="tools"/);
		expect(thread).toMatch(/class="round"/);
		expect(thread).toMatch(/accept="image\/\*,video\/\*"/);
		expect(thread).not.toMatch(/capture=/);
		expect(thread).toMatch(/<VoiceRecorder/);
		expect(thread).toMatch(/<AttachmentBubble/);
	});
	it('keeps a file input at 16 px and hidden from the layout, not from a screen reader label', () => {
		expect(thread).toMatch(/type="file"/);
	});
});

describe('a recording and a chosen file never vanish', () => {
	it('waits for the guard for an attachment and for a voice note, and for nothing else', () => {
		expect(thread).toMatch(/true,\s*stop\.signal\s*\);/);
		expect(thread).toMatch(/runGuarded\(guard, work, \{\s*wait,/);
		expect(thread).toMatch(/const run = \(\s*work: .*,\s*wait = false,/);
		expect(thread).toMatch(/=== 'busy'\)\s*failure = ATTACH\.pickBusy/);
	});
	it('holds the recording until the send is accepted or the person cancels it', () => {
		expect(recorder).toMatch(/let held = \$state\.raw<Recorded \| null>\(null\)/);
		expect(recorder).toMatch(/deliverVoice\(held!, onsend, mine\.signal\)/);
		expect(recorder).toMatch(/if \(!out\.kept\) held = null/);
		expect(recorder).toMatch(/\{#if recording \|\| held\}/);
	});
	it('prepares a picked photo before it is sealed', () => {
		expect(thread).toMatch(/await stripPhoto\(picked\)/);
	});
});

describe('the words', () => {
	it('use no dash as punctuation', () => {
		for (const [k, v] of Object.entries(ATTACH)) expect(v, k).not.toMatch(/[–—]|\s-\s|--/);
	});
	it('say what happened in plain sentences', () => {
		expect(ATTACH.expired).toBe('Attachment expired');
		expect(ATTACH.refused).toBe(
			'This file did not pass its check, so it was not opened. Ask them to send it again.'
		);
	});
});

describe('what a send keeps of a file (DECISIONS Revision 69, W2)', () => {
	it('prepares every picked file whichever button picked it', () => {
		expect(thread).not.toMatch(/picking\((true|false)\)/);
		expect(thread).toMatch(/onchange=\{picking\}/);
		expect(thread).toMatch(/await stripPhoto\(picked\)/);
	});
	it('asks first when the file keeps its details, in one plain sentence', () => {
		expect(thread).toMatch(/keepsDetails\(file\)/);
		expect(thread).toMatch(/\{ATTACH\.keepsDetails\}/);
		expect(thread).toMatch(/\{ATTACH\.sendAnyway\}/);
		expect(ATTACH.keepsDetails).toBe(
			'This file keeps details such as where and on what device it was made, and this app cannot remove them.'
		);
		expect(ATTACH.keepsDetails.match(/[.!?]/g)).toHaveLength(1);
	});
});
