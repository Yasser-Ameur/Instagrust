import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { walk } from '../../../test/source_files.ts';

// Words the app shows, outside the legal pages, may not type a span of time or an age that an
// operator sets in the server's configuration. A figure the software itself fixes may be typed
// only when it is listed here and the code that fixes it is read to prove it.

const src = new URL('../../', import.meta.url);
const repo = new URL('../../../../', import.meta.url);

// The files that state their figures on purpose: the legal pages read them from the server.
const SKIP = ['content/', 'lib/legal/tokens.ts'];

const SPAN = /\b\d+[ -](?:day|hour|week|month|year)s?\b/gi;
// A count of characters is a rule about a password, not an age.
const AGE =
	/\b(?:at least|aged|older than|younger than)\s+(\d+)\b(?!\s*characters)|\b(\d+) years? old\b/gi;

// The code is read for a line that is not a comment, with a trailing comment removed.
function codeLines(text: string): string[] {
	return text
		.split('\n')
		.filter((line) => !/^\s*(?:\/\/|\/\*|\*|<!--)/.test(line))
		.map((line) => line.replace(/\s\/\/\s.*$/, ''));
}

type Fixed = { text: string; source: string; pattern: RegExp };

// A typed figure that is a constant of the software, by file. Each is proved against its code.
const FIXED: Record<string, Fixed> = {
	// These two say a wait the server sent, in words; the only hour they type is the one a wait of 3600
	// seconds is called.
	'lib/auth/errors.ts': {
		text: '1 hour',
		source: 'web/src/lib/auth/errors.ts',
		pattern: /seconds === 3600/
	},
	'lib/media/messages.ts': {
		text: '1 hour',
		source: 'web/src/lib/media/messages.ts',
		pattern: /s === 3600/
	},
	'lib/account/words.ts': {
		text: '24 hours',
		source: 'crates/sn-privacy/src/export.rs',
		pattern: /created_at > now\(\) - interval '24 hours'/
	},
	// The notes notice says how long a note lives; the server fixes it and publishes it as note_hours.
	'lib/notes/notes.ts': {
		text: '24 hours',
		source: 'crates/sn-social/src/notes.rs',
		pattern: /NOTE_TTL_HOURS: u32 = 24;/
	},
	// The window in which a recipient can open an Instant is fixed in the query, not set by the operator.
	'lib/instants/words.ts': {
		text: '24 hours',
		source: 'crates/sn-social/src/instants.rs',
		pattern: /i\.created_at > now\(\) - interval '24 hours'/
	},
	'lib/components/RankedIntro.svelte': {
		text: '30 days',
		source: 'crates/sn-events/src/store.rs',
		pattern: /ts > now\(\) - interval '30 days'/
	}
};

function found(): Map<string, string[]> {
	const out = new Map<string, string[]>();
	for (const file of walk(src)) {
		const rel = file.href.slice(src.href.length);
		if (SKIP.some((s) => rel.startsWith(s))) continue;
		const hits: string[] = [];
		for (const line of codeLines(readFileSync(file, 'utf8'))) {
			for (const m of line.matchAll(SPAN)) hits.push(m[0]);
			for (const m of line.matchAll(AGE)) {
				// 18 is the age of majority, a fact of law and not of the configuration.
				if ((m[1] ?? m[2]) !== '18') hits.push(m[0]);
			}
		}
		if (hits.length > 0) out.set(rel, hits);
	}
	return out;
}

describe('figures typed in what the app shows', () => {
	it('names no span of time or age that the operator sets', () => {
		const stray: string[] = [];
		for (const [file, hits] of found()) {
			const allowed = FIXED[file]?.text;
			for (const hit of hits) if (hit !== allowed) stray.push(`${file}: ${hit}`);
		}
		expect(stray).toEqual([]);
	});

	it.each(Object.entries(FIXED))('%s keeps the fixed figure it types', (file, fixed) => {
		expect(found().get(file) ?? [], file).toContain(fixed.text);
		expect(readFileSync(new URL(fixed.source, repo), 'utf8'), fixed.source).toMatch(fixed.pattern);
	});
});

// The sentences of the limits an operator sets, which the app builds from what GET /meta publishes
// (the video length, the sign up resume window, the age a session must reach to reset an identity
// without a recovery code, the days an export link works). A span said in words is as typed as
// one in digits, so these files are read for those too.
const BUILT: Record<string, string> = {
	'lib/media/failure_words.ts': 'the length of a video (media.max_video_duration_ms)',
	'lib/capture/recorder.ts': 'the length of a recording (media.max_video_duration_ms)',
	'lib/capture/video_checks.ts': 'the length of a video (media.max_video_duration_ms)',
	'lib/auth/signup.ts': 'the sign up resume window (auth.signup_resume_minutes)',
	'lib/identity/change.ts': 'the session age for a reset (auth.identity_reset_session_hours)',
	'lib/identity/reset.ts': 'the session age for a reset (auth.identity_reset_session_hours)',
	'routes/(app)/settings/identity/ResetConfirm.svelte':
		'the session age for a reset (auth.identity_reset_session_hours)',
	'lib/account/words.ts': 'the days an export link works (safety.export_ttl_days)'
};
const IN_WORDS =
	/\b\d+[ -](?:second|minute)s?\b|\b(?:a|one|two|a few|several) (?:minute|day|week)s?(?: old)?\b|\bless than an? (?:minute|hour|day)\b/gi;

describe('limits an operator sets, built from GET /meta', () => {
	it.each(Object.entries(BUILT))('%s types no figure for %s', (file, what) => {
		const typed: string[] = [];
		for (const line of codeLines(readFileSync(new URL(file, src), 'utf8'))) {
			for (const m of line.matchAll(IN_WORDS)) typed.push(m[0]);
			for (const m of line.matchAll(SPAN)) if (m[0] !== FIXED[file]?.text) typed.push(m[0]);
		}
		expect(typed, what).toEqual([]);
	});
});
