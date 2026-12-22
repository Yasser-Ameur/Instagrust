// The recovery kit's logic (PRD R6, CONTEXT "Recovery kit"): the key shown in groups of four,
// the read back of 4 of its characters at positions drawn at random, and the text file the user
// can download. Nothing here stores the kit.

const GROUP = 4;
const CHECKS = 4;

export const SENSITIVE_WARNING =
	'Your recovery codes are as sensitive as your password: anyone with one of them and your username can set a new password.';
export const LOSS_WARNING = 'Losing every device and the recovery key loses chat history.';
// On the kit of a rotation or a reset, which draw a new recovery key and leave the codes.
export const CODES_KEPT = 'Your recovery codes have not changed. Keep the ones you saved.';

export function keyGroups(key: string): string[] {
	const groups: string[] = [];
	for (let i = 0; i < key.length; i += GROUP) groups.push(key.slice(i, i + GROUP));
	return groups;
}

// A uniform integer in [0, n), from the browser's cryptographic generator.
function uniform(n: number): number {
	const limit = Math.floor(0x1_0000_0000 / n) * n;
	const buf = new Uint32Array(1);
	for (;;) {
		crypto.getRandomValues(buf);
		if (buf[0] < limit) return buf[0] % n;
	}
}

// Four distinct positions of a key of this length, in ascending order.
export function pickPositions(length: number): number[] {
	const picked = new Set<number>();
	while (picked.size < CHECKS) picked.add(uniform(length));
	return [...picked].sort((a, b) => a - b);
}

export function positionLabel(position: number): string {
	return `Group ${Math.floor(position / GROUP) + 1}, character ${(position % GROUP) + 1}`;
}

// The read back check, a pure function so the screen and the tests share it. An answer matches
// when, ignoring case and spaces around it, it is the key's character at its position. The
// letters I, L, O and U never occur in a key (the crate's parser refuses them rather than
// guessing), so they get their own sentence. No message ever names the right character.
export const READBACK_WRONG =
	'Some characters do not match the key. Look at the key again and correct them.';
export const READBACK_LOOKALIKE =
	'This key has no letters I, L, O or U. Look at the key again and correct the marked characters.';

export function readbackCheck(
	key: string,
	positions: readonly number[],
	answers: readonly string[]
): { ok: boolean; wrong: boolean[]; message: string } {
	const typed = positions.map((_, i) => (answers[i] ?? '').trim().toUpperCase());
	const wrong = positions.map((p, i) => typed[i] !== key[p].toUpperCase());
	const ok = !wrong.includes(true);
	const lookalike = typed.some((t) => /^[ILOU]$/.test(t));
	return { ok, wrong, message: ok ? '' : lookalike ? READBACK_LOOKALIKE : READBACK_WRONG };
}

export function kitText(kit: {
	username: string;
	recoveryCodes: readonly string[];
	recoveryKey: string;
}): string {
	return [
		`Recovery kit for ${kit.username}`,
		'',
		...(kit.recoveryCodes.length > 0
			? ['Recovery codes (each works once):', ...kit.recoveryCodes.map((code) => `  ${code}`), '']
			: []),
		'Recovery key:',
		`  ${keyGroups(kit.recoveryKey).join(' ')}`,
		'',
		SENSITIVE_WARNING,
		LOSS_WARNING,
		''
	].join('\n');
}
