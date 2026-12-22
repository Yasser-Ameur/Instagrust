import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { BACKUP_TEXT } from '../settings/backup/words.ts';
import { LINK_SENTENCES } from '#lib/chat/history.ts';
import { LINK_TEXT, registeredWords } from './words.ts';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

function sentences(table: Record<string, unknown>): string[] {
	return Object.values(table).flatMap((v) =>
		typeof v === 'string' ? [v] : typeof v === 'function' ? [v(1), v(3)] : []
	);
}

describe('the link and backup screens', () => {
	it('use no dash as punctuation in any sentence', () => {
		for (const s of [...sentences(LINK_TEXT), ...sentences(BACKUP_TEXT)]) {
			expect(s, s).not.toMatch(/[–—]| - /);
		}
	});

	it('put device names in bdi, never in markup built from text', () => {
		for (const file of ['./+page.svelte', '../settings/backup/+page.svelte']) {
			const source = read(file);
			expect(source).not.toContain('{@html');
		}
		expect(read('./+page.svelte')).toContain('<bdi>{target?.name}</bdi>');
		expect(read('../settings/backup/+page.svelte')).toContain('<bdi>');
	});

	it('keep the confirm step honest: what went wrong is shown there, with the rotation one click away', () => {
		const page = read('./+page.svelte');
		// The prompt is replaced by the linking sentence and put back, so its own failure is lost:
		// the page keeps the sentence and hands it to the prompt as its notice.
		expect(page).toContain('notice={confirmFailure}');
		// The chat key can be changed on this screen, with the kit, and the link goes on after it.
		expect(page).toContain('rotateWhenDue');
		expect(page).toContain('<RecoveryKit');
		expect(page).toContain('onconfirm={rotateFirst}');
		// The key changes before the comparison starts, never after it (Revision 77): the
		// hello is sent only when no rotation is due, or once it was done.
		expect(page).toContain('if (!rotationNeeded) await beginComparison();');
		expect(page).toMatch(
			/rotationNeeded = false;\s+confirmFailure = '';\s+try \{\s+await beginComparison\(\);/
		);
		const rotate = page.slice(page.indexOf('async function rotateFirst'));
		expect(rotate.slice(0, rotate.indexOf('\n\t}\n'))).not.toContain('link(');
		expect(LINK_TEXT.rotateHere).toContain('change the key here');
	});

	it('never send the person to another device when the control below rotates the key here', () => {
		const page = read('./+page.svelte');
		expect(LINK_TEXT.rotationDue).toContain('must change before a new device can join');
		expect(LINK_TEXT.rotationDue).not.toMatch(/other devices|Open the app/);
		expect(page).toContain('compareFailure = T.rotationLate;');
		expect(page).toContain("confirmFailure = rotationNeeded ? T.rotationDue : '';");
		expect(page).not.toContain("new DeviceError('rotation_due').message");
	});

	it('offer the removal on the new device after a transfer it cannot open, as the sentence says', () => {
		const page = read('./+page.svelte');
		expect(page).toContain("stage = 'refused'");
		expect(page).toContain('needsStartOver(e)');
		const branch = page.slice(page.indexOf("stage === 'refused'"));
		expect(branch.slice(0, 500)).toContain('onclick={startAgain}');
		expect(branch.slice(0, 500)).toContain('T.startOver}');
		expect(LINK_SENTENCES.bad_archive).toContain('start over');
		expect(LINK_TEXT.startOver.toLowerCase()).toContain('start over');
	});

	it('keep the code scanner and the paste field on one screen', () => {
		const scan = read('../../../lib/components/QrScan.svelte');
		expect(scan).toContain('<textarea');
		expect(scan).toContain('Scan with the camera');
		expect(scan).not.toContain('{@html');
	});

	it('keeps the confirm control behind the digits and the tick, and "They are different" sends nothing', () => {
		const page = read('./+page.svelte');
		expect(page).toContain('<fieldset class="gate" disabled={!agreed || !digits}>');
		expect(LINK_TEXT.compareSame).toBe('The code on my other device is the same');
		expect(LINK_TEXT.compareDifferent).toBe('They are different');
		const handler = page.slice(page.indexOf('function theyDiffer'));
		const body = handler.slice(0, handler.indexOf('\n\t}'));
		expect(body).not.toMatch(/sendLink|api\(|link\(/);
		expect(page).toContain("href={resolve('/(app)/settings/devices')}");
	});

	it('ends a comparison that cannot go on with a sentence and a way to start again', () => {
		const page = read('./+page.svelte');
		expect(page).toContain('{:else if compareStopped}');
		expect(page).toContain('onclick={again}');
		expect(page).toContain('{hadWait ? T.tryAgain : T.startAgain}');
		// B shows the sentence of a stopped comparison and a new code.
		expect(page).toContain("e.kind === 'stopped'");
		expect(LINK_SENTENCES.no_answer).toBe(
			'The other device did not answer. Nothing was sent. Start again from the other device.'
		);
		expect(LINK_SENTENCES.stopped).toMatch(/^The comparison was stopped\./);
	});

	it('shows digits of at least 24 px, in tabular figures, on both devices', () => {
		const page = read('./+page.svelte');
		expect(page).toMatch(/\.digits \{[^}]*font-size: 2rem;/);
		expect(page).toContain('font-variant-numeric: tabular-nums');
		expect(page.match(/class="digits"/g)).toHaveLength(2);
	});

	it('says when the pending device was registered, in plain words', () => {
		const now = Date.parse('2026-12-19T12:00:00Z');
		expect(registeredWords('2026-12-19T11:59:40Z', now)).toBe(
			'This device was registered just now.'
		);
		expect(registeredWords('2026-12-19T11:57:00Z', now)).toBe(
			'This device was registered 3 minutes ago.'
		);
		expect(registeredWords('2026-12-19T09:00:00Z', now)).toBe(
			'This device was registered 3 hours ago.'
		);
		expect(registeredWords(null, now)).toBe('');
		expect(LINK_TEXT.pendingMany(3)).toContain('3 devices are waiting');
	});
});

describe('the link screens, hello and wait cases', () => {
	it('names the one control that goes back, and gives the hello back when it is chosen', () => {
		const page = read('./+page.svelte');
		// Two buttons that both said Cancel and did the same: the step up prompt has none here.
		expect(page.match(/<StepUp/g)).toHaveLength(2);
		expect(page.match(/showCancel=\{false\}/g)).toHaveLength(2);
		expect(page).not.toContain('oncancel={again}');
		expect(LINK_TEXT.cancel).toBe('Choose another code');
		expect(page.match(/onclick=\{chooseAnother\}>\{T\.cancel\}/g)).toHaveLength(2);
		// Choosing another code lets the server give the hello back; a stop or a "different" does not.
		expect(page).toContain('releaseHello');
		const chosen = page.slice(page.indexOf('async function chooseAnother'));
		expect(chosen.slice(0, chosen.indexOf('\n\t}\n'))).toContain('await releaseHello(target)');
		const differ = page.slice(page.indexOf('function theyDiffer'));
		expect(differ.slice(0, differ.indexOf('\n\t}\n'))).not.toContain('releaseHello');
	});

	it('keeps asking about the comparison while its digits are on screen', () => {
		const page = read('./+page.svelte');
		const watch = page.slice(page.indexOf('function watchReveal'));
		const body = watch.slice(0, watch.indexOf('\n\t}\n'));
		// A shown code is asked about again, slower, so the end of the comparison replaces it.
		expect(body).toContain("digits = (await readReveal(chat!, target!, io())) ?? '';");
		expect(body).toContain('digits ? 3000 : 1500');
		expect(page).toContain("phase !== 'confirm'");
	});

	it('keeps the sentence of a stopped comparison on the new device until new digits come', () => {
		const page = read('./+page.svelte');
		expect(page).toContain('stoppedNote = failureSentence(e);');
		expect(page).toContain('{#if stoppedNote && !current?.digits}');
		// The look that follows does not clear it: only showFailure is cleared there.
		const look = page.slice(page.indexOf('async function look'));
		expect(look.slice(0, look.indexOf('\n\t}\n'))).not.toContain("stoppedNote = ''");
	});

	it('puts the digits of the new device above its code, moves focus to them and announces them', () => {
		const page = read('./+page.svelte');
		const shown = page.indexOf('{#if current?.digits}');
		expect(shown).toBeGreaterThan(0);
		expect(shown).toBeLessThan(page.indexOf('<QrShow'));
		expect(shown).toBeLessThan(page.indexOf('id="link-code"'));
		expect(page).toContain('bind:this={digitsTitle}');
		expect(page).toContain('digitsTitle?.focus()');
		expect(page).toMatch(/<h2[^>]*tabindex="-1"[^>]*bind:this=\{digitsTitle\}/);
		expect(page).toMatch(/role="status"[^>]*>\s*\{T\.newCompareNote\}|aria-live="polite"/);
		expect(LINK_TEXT.newCompareNote).toContain('Check that your other device shows the same code');
	});
});

describe('the link screens, limit cases', () => {
	it('holds "Try again" until the wait the server named is over', () => {
		const page = read('./+page.svelte');
		expect(LINK_TEXT.tryAgain).toBe('Try again');
		expect(page).toContain('disabled={waiting}');
		expect(page).toContain('T.tryAgain');
		expect(page).toContain('e.retryAfterS');
		expect(page).toMatch(/setTimeout\(\(\) => \(waiting = false\), /);
		// Starting again, or leaving the page, drops the timer.
		const again = page.slice(page.indexOf('function again()'));
		expect(again.slice(0, again.indexOf('\n\t}\n'))).toContain('waiting = false');
		expect(page).toContain('clearTimeout(waitTimer)');
	});

	it('shows the digits on the existing device first in the view, focused and announced', () => {
		const page = read('./+page.svelte');
		expect(page).toMatch(/<h2[^>]*tabindex="-1"[^>]*bind:this=\{compareHeading\}/);
		expect(page).toMatch(/<div class="compare" role="status" aria-live="polite">/);
		expect(page).toContain('compareHeading?.focus({ preventScroll: true })');
		expect(page).toContain("compareHeading?.scrollIntoView({ block: 'start' })");
		// The digits sit inside the announced region, above the tick and the confirm control.
		const region = page.indexOf('<div class="compare"');
		expect(region).toBeGreaterThan(0);
		expect(page.indexOf('class="digits" aria-label={T.compareCode}>{digits}')).toBeGreaterThan(
			region
		);
		expect(page.indexOf('class="digits" aria-label={T.compareCode}>{digits}')).toBeLessThan(
			page.indexOf('class="same"')
		);
	});
});
