import type { Meta } from '#lib/api/types.ts';

// Every number a legal page states, a span of time or an age, is a token in its file and not a
// number typed there. The file says `{{deletion_grace_days}}`; the page shows what the server's own
// configuration says. A token this file does not know stops the build (vite.config.ts) and fails a
// test, so a typo can never reach a reader as braces.

// A paragraph that holds only one of these is replaced by a block, not by text (the page).
export const SLOTS = ['operator', 'legal-bases', 'not-affiliated'];

// Whole years when the days are a whole number of them, else days.
export function duration(days: number): string {
	const years = days / 365;
	if (days >= 365 && Number.isInteger(years)) return `${years} year${years === 1 ? '' : 's'}`;
	return `${days} day${days === 1 ? '' : 's'}`;
}

// The figures the server publishes, by token: how each is read from its answer.
const FROM_SERVER: Record<string, (meta: Meta) => number | undefined> = {
	deletion_grace_days: (m) => m.deletion_grace_days,
	export_link_days: (m) => m.retention?.export_link_days,
	audit_log_days: (m) => m.retention?.audit_log_days,
	report_days: (m) => m.retention?.report_days,
	notification_days: (m) => m.retention?.notification_days,
	evidence_days: (m) => m.retention?.evidence_days,
	// How long an author keeps sent instants (instants.archive_days), published on its own.
	instants_archive_days: (m) => m.instants_archive_days,
	chat_message_days: (m) => m.retention?.chat_message_days,
	session_days: (m) => m.retention?.session_days,
	session_idle_days: (m) => m.retention?.session_idle_days,
	min_age: (m) => m.min_age,
	terms_version: (m) => m.terms_version,
	// Published only while learned ranking is configured, so a page asks for it only inside its own case.
	rank_records_days: (m) => m.rank_records_days
};

// A bare number, not a span of days.
const BARE = new Set(['min_age', 'terms_version']);

// The tokens the server publishes only in some cases: a page may hold one inside a case that is shown
// only then.
export const OPTIONAL_TOKENS: readonly string[] = ['rank_records_days'];

// The tokens every answer must hold.
export const FIGURE_TOKENS: readonly string[] = Object.keys(FROM_SERVER).filter(
	(name) => !OPTIONAL_TOKENS.includes(name)
);

// Whether a model orders Ranked on this instance right now. A server that does not say is read as off.
export const stage2On = (meta: Meta | null | undefined): boolean => meta?.rank_stage2 === true;

// Whether the operator configured learned ranking, which is when the files made from the records
// exist and are kept for the days it publishes, whether or not a model orders a feed at this moment.
// A server that says only that a model orders the feeds has it configured too.
export const rankConfigured = (meta: Meta | null | undefined): boolean =>
	meta?.rank_configured === true || stage2On(meta);

// What the software itself fixes, which no file of configuration changes. Each is proved against
// the code that does it by a test, which reads `source` and wants `pattern` in it.
export const FIXED_FIGURES: Record<string, { text: string; source: string; pattern: RegExp }> = {
	story_hours: {
		text: '24 hours',
		source: 'crates/sn-social/src/write.rs',
		pattern: /const STORY_HOURS: &str = "24 hours";/
	},
	// A note shows for 24 hours (the database holds the same bound) and is at most 60 characters as a
	// person counts them.
	note_hours: {
		text: '24 hours',
		source: 'crates/sn-social/src/notes.rs',
		pattern: /pub const NOTE_TTL_HOURS: u32 = 24;/
	},
	note_characters: {
		text: '60 characters',
		source: 'crates/sn-social/src/notes.rs',
		pattern: /pub const NOTE_MAX_GRAPHEMES: usize = 60;/
	},
	// The hourly job that deletes a note past its time runs every hour (note.expire); a backlog of
	// more than one batch can make it later, so the notice says usually.
	note_purge: {
		text: 'an hour',
		source: 'crates/sn-social/src/notes.rs',
		pattern: /pub\(crate\) const EXPIRE_EVERY: Duration = Duration::from_secs\(3600\);/
	},
	// A recipient can open an instant for 24 hours from sending: the statement that records the open
	// reads the instant inside that window.
	instant_hours: {
		text: '24 hours',
		source: 'crates/sn-social/src/instants.rs',
		pattern: /i\.id = \$2 AND i\.state = 1 AND i\.created_at > now\(\) - interval '24 hours'/
	},
	// The jobs that end the recipients' window (instants.expire) and delete past the archive time
	// (instants.archive) run every hour, in the same constant.
	instant_purge: {
		text: 'an hour',
		source: 'crates/sn-social/src/instants.rs',
		pattern: /pub\(crate\) const EVERY: Duration = Duration::from_secs\(3600\);/
	},
	// A photo no row refers to any more is collected an hour later by blob.gc, which runs hourly, so
	// the file is gone within two hours of its release.
	file_removal: {
		text: 'two hours',
		source: 'crates/sn-media/src/blobs.rs',
		pattern: /AND zero_since < now\(\) - interval '1 hour'/
	},
	upload_pending_hours: {
		text: '24 hours',
		source: 'crates/sn-media/src/jobs.rs',
		pattern: /created_at < now\(\) - interval '24 hours'/
	},
	upload_failed_days: {
		text: '7 days',
		source: 'crates/sn-media/src/jobs.rs',
		pattern: /updated_at < now\(\) - interval '7 days'/
	},
	session_record_days: {
		text: '30 days',
		source: 'crates/sn-accounts/src/prune.rs',
		pattern: /coalesce\(ended_at, expires_at\) < now\(\) - interval '30 days'/
	},
	affinity_days: {
		text: '30 days',
		source: 'crates/sn-events/src/store.rs',
		pattern: /ts > now\(\) - interval '30 days'/
	},
	// The partitions of the records and the hourly totals are dropped past 90 days (the same
	// function does both).
	feed_record_days: {
		text: '90 days',
		source: 'migrations/0006_events.sql',
		pattern:
			/NOT BETWEEN today - 90 AND today \+ 31[\s\S]*DELETE FROM feed_totals WHERE hour < \(today - 90\)/
	},
	// The database refuses to prune the security log inside three years, whatever the setting says.
	audit_floor: {
		text: 'three years',
		source: 'migrations/0000_base.sql',
		pattern: /at < least\(before, now\(\) - interval '3 years'\)/
	},
	// Builds of one export an account can ask for in any 24 hours, deleting and restoring included.
	export_builds: {
		text: 'two',
		source: 'crates/sn-privacy/src/export.rs',
		pattern: /const MAX_BUILDS_A_DAY: i64 = 2;/
	},
	transfer_days: {
		text: '7 days',
		source: 'crates/sn-devices/src/routes/archive.rs',
		pattern: /const HISTORY_DAYS: i32 = 7;/
	},
	revoked_device_days: {
		text: '30 days',
		source: 'crates/sn-devices/src/gc.rs',
		pattern: /revoked_at < now\(\) - interval '30 days'/
	},
	key_package_days: {
		text: '60 days',
		source: 'crates/sn-devices/src/lib.rs',
		pattern: /KEY_PACKAGE_DAYS: i64 = 60;/
	},
	job_row_days: {
		text: '7 days',
		source: 'crates/sn-jobs/src/runner.rs',
		pattern: /PURGE_OLDER_THAN: Duration = Duration::from_secs\(7 \* 24 \* 3600\)/
	},
	export_interval_hours: {
		text: '24 hours',
		source: 'crates/sn-privacy/src/export.rs',
		pattern: /created_at > now\(\) - interval '24 hours'/
	},
	// The notice says at most 30 days. The journal keeps 28 days of files, which close daily, and a
	// deletion can come a day late (deploy/tests/test-log-retention.sh checks the Caddy side).
	log_days: {
		text: '30 days',
		source: 'deploy/journald@snd.conf',
		pattern: /^MaxRetentionSec=28day$/m
	},
	backup_days: {
		text: '30 days',
		source: 'deploy/backup/env.example',
		pattern: /^SND_BASE_KEEP_DAYS=30$/m
	},
	blob_backup_days: {
		text: '7 days',
		source: 'deploy/backup/snd-blobs-backup',
		pattern: /--keep-within 7d/
	}
};

const TOKEN = /\{\{([A-Za-z0-9_-]+)\}\}/g;

// The names of the tokens in a text, each once, in order, slots not counted.
export function tokensIn(text: string): string[] {
	const names = [...text.matchAll(TOKEN)].map((m) => m[1]).filter((n) => !SLOTS.includes(n));
	return [...new Set(names)];
}

export function unknownTokens(text: string): string[] {
	return tokensIn(text).filter((n) => !(n in FROM_SERVER) && !(n in FIXED_FIGURES));
}

// Whether the answer holds every figure a file may ask for. A server that does not publish them
// (an older one) leaves the page unable to say what it states, so it says that instead.
export function haveFigures(meta: Meta | null | undefined): meta is Meta {
	if (!meta) return false;
	const names = rankConfigured(meta) ? [...FIGURE_TOKENS, ...OPTIONAL_TOKENS] : FIGURE_TOKENS;
	return names.every((name) => {
		const value = FROM_SERVER[name](meta);
		return typeof value === 'number' && Number.isInteger(value) && value >= 1;
	});
}

// The text with every token replaced; a token that is unknown, or that the answer lacks, throws,
// so a wrong number is never shown in its place.
export function fillTokens(text: string, meta: Meta): string {
	return text.replace(TOKEN, (whole, name: string) => {
		if (SLOTS.includes(name)) return whole;
		const fixed = FIXED_FIGURES[name];
		if (fixed) return fixed.text;
		const read = FROM_SERVER[name];
		if (!read) throw new Error(`the legal text has a token this app does not know: ${name}`);
		const value = read(meta);
		if (typeof value !== 'number') throw new Error(`the server did not publish ${name}`);
		return BARE.has(name) ? String(value) : duration(value);
	});
}
