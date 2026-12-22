// The audit log (GET /mod/audit): read only, newest first, a page at a time. Every value is text
// the server holds; the screen shows it inert.

import { modApi, type AuditRow, type ModApi } from './api.ts';
import { refusal } from './messages.ts';

export class AuditControl {
	rows: AuditRow[] = [];
	loaded = false;
	loading = false;
	error = '';
	private cursor: string | null = null;

	constructor(
		private readonly api: Pick<ModApi, 'audit'> = modApi,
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
			const page = await this.api.audit(this.loaded ? this.cursor : null);
			const have = new Set(this.rows.map((r) => r.id));
			const fresh = (Array.isArray(page.items) ? page.items : []).filter((r) => !have.has(r.id));
			this.rows = [...this.rows, ...fresh];
			this.cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			this.loaded = true;
		} catch (e) {
			this.error = refusal(e, 'load').words;
		} finally {
			this.loading = false;
			this.onChange();
		}
	}
}

// The detail of a row as text: the server's object, written out with its keys in order.
export function detailText(detail: unknown): string {
	if (typeof detail === 'string') return detail;
	try {
		return JSON.stringify(detail, null, 1) ?? '';
	} catch {
		return '';
	}
}
