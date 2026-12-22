// The target mapping of a notice (POST /mod/reports/{id}/target). A notice names an address the
// server could not match to a post, a comment or an account. The moderator says what it points to,
// sees what the server found (a post can be looked up first; for a comment or an account the
// server checks when the mapping is confirmed, and the answer shows what it resolved), and then
// confirms. Nothing is mapped before that.

import type { Id, PostView } from '#lib/api/types.ts';
import { ActionGuard } from './guard.ts';
import { retryWait } from '#lib/auth/errors.ts';
import { modApi, type ModApi } from './api.ts';
import { refusal } from './messages.ts';
import { MOD_TEXT } from './sentences.ts';

export type MapType = 'post' | 'comment' | 'user';

export const MAP_ID = /^[0-9]{1,19}$/;

// What the address of a notice looks like it names, so the moderator need not copy a number:
// `/p/{id}` is a post and `/p/{post}/c/{id}` a comment, on any host. An account address holds a
// username, not a number, and gives nothing.
export function suggestTarget(url: string | null): { type: MapType; id: Id } | null {
	if (!url) return null;
	let path: string;
	try {
		path = new URL(url).pathname;
	} catch {
		return null;
	}
	const comment = /^\/p\/[0-9]+\/c\/([0-9]+)\/?$/.exec(path);
	if (comment) return { type: 'comment', id: comment[1] };
	const post = /^\/p\/([0-9]+)\/?$/.exec(path);
	return post ? { type: 'post', id: post[1] } : null;
}

export function idProblem(id: string): string | null {
	if (id.trim() === '') return MOD_TEXT.mapNeedId;
	return MAP_ID.test(id.trim()) ? null : MOD_TEXT.mapBadId;
}

export type MapStage = 'form' | 'found' | 'mapping' | 'done';

export class MapControl {
	stage: MapStage = 'form';
	found: PostView | null = null;
	error = '';
	type: MapType = 'post';
	id = '';
	private readonly guard: ActionGuard;

	constructor(
		private readonly reportId: Id,
		private readonly api: Pick<ModApi, 'post' | 'mapTarget'> = modApi,
		private readonly onChange: () => void = () => {},
		private readonly onMapped: () => Promise<void> | void = () => {},
		now: () => number = Date.now
	) {
		this.guard = new ActionGuard(now);
	}

	locked(): boolean {
		return this.guard.locked();
	}

	holdMs(): number {
		return this.guard.remaining();
	}

	// Look up what the number names, as far as the server lets a moderator look: a post is read,
	// a comment or an account is checked at confirmation.
	async lookup(type: MapType, id: string): Promise<void> {
		const problem = idProblem(id);
		this.type = type;
		this.id = id.trim();
		if (problem) {
			this.error = problem;
			this.onChange();
			return;
		}
		if (this.stage === 'mapping' || !this.guard.begin()) return;
		this.error = '';
		this.found = null;
		this.onChange();
		let hold = 0;
		try {
			if (type === 'post') this.found = await this.api.post(this.id);
			this.stage = 'found';
		} catch (e) {
			const r = refusal(e, 'post');
			this.error = r.words;
			hold = retryWait(e)?.ms ?? 0;
		} finally {
			this.guard.end(hold);
		}
		this.onChange();
	}

	// Back to choosing; what was typed stays.
	change(): void {
		if (this.stage === 'found') {
			this.stage = 'form';
			this.found = null;
			this.onChange();
		}
	}

	async confirm(): Promise<void> {
		if (this.stage !== 'found' || !this.guard.begin()) return;
		this.stage = 'mapping';
		this.error = '';
		this.onChange();
		let hold = 0;
		try {
			await this.api.mapTarget(this.reportId, this.type, this.id);
			this.stage = 'done';
			// What the server resolved is read afterwards; failing to read it unmaps nothing.
			await Promise.resolve(this.onMapped()).catch(() => {});
		} catch (e) {
			const r = refusal(e, 'map');
			this.error = r.words;
			hold = retryWait(e)?.ms ?? 0;
			this.stage = 'found';
		} finally {
			this.guard.end(hold);
		}
		this.onChange();
	}
}
