// The statements of reasons a person received (DSA article 17, DESIGN 4.4.3): one entry per
// decision, with its ground, the facts, whether software made it, and how to object. All of it is
// shown as text. A value the app has no words for is shown as the server wrote it.

import { api } from '#lib/api/client.ts';
import type { Page, StatementView } from '#lib/api/types.ts';
import { safetyMessage } from './messages.ts';
import {
	STATEMENTS_TEXT,
	STATEMENT_ACTION,
	STATEMENT_GROUND,
	STATEMENT_TARGET
} from './sentences.ts';

export type StatementsApi = { list(cursor: string | null): Promise<Page<StatementView>> };

export const statementsApi: StatementsApi = {
	list: (cursor) =>
		api<Page<StatementView>>(
			'GET',
			cursor === null ? '/me/statements' : `/me/statements?cursor=${encodeURIComponent(cursor)}`
		)
};

export type StatementShown = {
	id: string;
	decision: string;
	about: string;
	ground: string;
	reference: string;
	facts: string;
	redress: string;
	maker: string;
	sent: string;
};

export function describeStatement(s: StatementView): StatementShown {
	return {
		id: s.id,
		decision: STATEMENT_ACTION[s.action] ?? String(s.action),
		about: STATEMENT_TARGET[s.target_type] ?? String(s.target_type),
		ground: STATEMENT_GROUND[s.ground] ?? String(s.ground),
		reference: s.reference,
		facts: s.facts,
		redress: s.redress,
		maker: s.automated ? STATEMENTS_TEXT.software : STATEMENTS_TEXT.person,
		sent: s.created_at
	};
}

export class StatementsControl {
	items: StatementShown[] = [];
	loaded = false;
	loading = false;
	error = '';
	private cursor: string | null = null;

	constructor(
		private readonly api: StatementsApi = statementsApi,
		private readonly onChange: () => void = () => {}
	) {}

	get more(): boolean {
		return this.cursor !== null;
	}

	async load(): Promise<void> {
		if (this.loading || (this.loaded && this.cursor === null)) return;
		this.loading = true;
		this.error = '';
		this.onChange();
		try {
			const page = await this.api.list(this.loaded ? this.cursor : null);
			const have = new Set(this.items.map((i) => i.id));
			const fresh = (Array.isArray(page.items) ? page.items : []).filter((s) => !have.has(s.id));
			this.items = [...this.items, ...fresh.map(describeStatement)];
			this.cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			this.loaded = true;
		} catch (e) {
			this.error = safetyMessage({}, e);
		} finally {
			this.loading = false;
			this.onChange();
		}
	}
}
