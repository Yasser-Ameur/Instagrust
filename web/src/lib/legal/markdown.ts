// A small, safe reader for the legal pages. It knows headings (levels 1 to 3, with an optional
// `{#id}` after the text), paragraphs, bulleted and numbered lists, links, strong and emphasis,
// and nothing else. It returns a tree of plain data that the page renders with Svelte's own
// elements, so nothing the files hold can become markup: a tag in the text stays characters, and
// a link to anything but https, http, mailto or a path of this site loses its address. No
// markdown library is added: the grammar is this small and the files are the operator's own.

export type Inline =
	| { type: 'text'; text: string }
	| { type: 'strong'; children: Inline[] }
	| { type: 'em'; children: Inline[] }
	| { type: 'link'; href: string; children: Inline[] };

// A paragraph or a list item may begin with a marker that says when it is shown. Learned ranking has
// three states: never configured, configured with a model that orders the feeds, and configured while
// no model does (its files missing or past the days the operator keeps them), when the feed is newest
// first and Reels are popular.
//   `stage2`        a model orders the feeds
//   `no-stage2`     no model orders them, configured or not
//   `configured`    the operator configured it: the files exist and are kept for the published days
//   `unconfigured`  it was never configured
//   `fallback`      configured, and no model orders the feeds
//   `records`       Ranked keeps records about the viewer: every state but the fallback, where the
//                   feed is the plain one and only hourly totals are counted
export type Case = 'stage2' | 'no-stage2' | 'configured' | 'unconfigured' | 'fallback' | 'records';

export type Block =
	| { type: 'heading'; level: 1 | 2 | 3; id: string | null; inline: Inline[] }
	| { type: 'p'; inline: Inline[]; when?: Case }
	// `whens` is there only when an item has a case, one entry for each item.
	| { type: 'ul' | 'ol'; items: Inline[][]; whens?: (Case | null)[] };

const UNSAFE = String.raw`[^\s"'<>\x60\\]`;
const SAFE_HREF = [
	new RegExp(`^https?://${UNSAFE}+$`, 'i'),
	new RegExp(`^mailto:${UNSAFE}+$`, 'i'),
	new RegExp(`^/(?!/)${UNSAFE}*$`)
];

// The address when it is safe to link, else null.
export function safeHref(href: string): string | null {
	return SAFE_HREF.some((re) => re.test(href)) ? href : null;
}

function push(out: Inline[], node: Inline): void {
	const last = out[out.length - 1];
	if (node.type === 'text' && last?.type === 'text') last.text += node.text;
	else if (!(node.type === 'text' && node.text === '')) out.push(node);
}

export function parseInline(s: string): Inline[] {
	const out: Inline[] = [];
	let i = 0;
	while (i < s.length) {
		const rest = s.slice(i);
		if (rest.startsWith('[')) {
			const m = /^\[([^\]]*)\]\(((?:[^()]|\([^()]*\))*)\)/.exec(rest);
			if (m) {
				const href = safeHref(m[2]);
				const children = parseInline(m[1]);
				if (href === null) children.forEach((c) => push(out, c));
				else push(out, { type: 'link', href, children });
				i += m[0].length;
				continue;
			}
		}
		if (rest.startsWith('**')) {
			const end = rest.indexOf('**', 2);
			if (end > 2) {
				push(out, { type: 'strong', children: parseInline(rest.slice(2, end)) });
				i += end + 2;
				continue;
			}
		}
		if (rest.startsWith('*')) {
			const end = rest.indexOf('*', 1);
			if (end > 1) {
				push(out, { type: 'em', children: parseInline(rest.slice(1, end)) });
				i += end + 1;
				continue;
			}
		}
		push(out, { type: 'text', text: s[i] });
		i += 1;
	}
	return out;
}

const CASE = /^\[\[(stage2|no-stage2|configured|unconfigured|fallback|records)\]\]\s*/;

// The case a text begins with, and the text without it.
function splitCase(text: string): { when: Case | null; text: string } {
	const m = CASE.exec(text);
	return m ? { when: m[1] as Case, text: text.slice(m[0].length) } : { when: null, text };
}

const HEADING = /^(#{1,3})\s+(.*?)(?:\s+\{#([A-Za-z][A-Za-z0-9_-]*)\})?\s*$/;
const BULLET = /^[-*]\s+(.*)$/;
const NUMBER = /^\d+\.\s+(.*)$/;

export function parseMarkdown(source: string): Block[] {
	const blocks: Block[] = [];
	let paragraph: string[] = [];
	let list: { type: 'ul' | 'ol'; items: string[] } | null = null;

	const flush = (): void => {
		if (paragraph.length > 0) {
			const { when, text } = splitCase(paragraph.join(' '));
			blocks.push(
				when
					? { type: 'p', inline: parseInline(text), when }
					: { type: 'p', inline: parseInline(text) }
			);
		}
		paragraph = [];
		if (list) {
			const parts = list.items.map(splitCase);
			const items = parts.map((part) => parseInline(part.text));
			blocks.push(
				parts.some((part) => part.when)
					? { type: list.type, items, whens: parts.map((part) => part.when) }
					: { type: list.type, items }
			);
		}
		list = null;
	};

	for (const raw of source.split(/\r?\n/)) {
		const line = raw.trimEnd();
		if (line.trim() === '') {
			flush();
			continue;
		}
		const heading = HEADING.exec(line);
		if (heading) {
			flush();
			blocks.push({
				type: 'heading',
				level: heading[1].length as 1 | 2 | 3,
				id: heading[3] ?? null,
				inline: parseInline(heading[2])
			});
			continue;
		}
		const bullet = BULLET.exec(line);
		const number = bullet ? null : NUMBER.exec(line);
		const item = bullet ?? number;
		if (item) {
			const type = bullet ? 'ul' : 'ol';
			if (list && list.type !== type) flush();
			if (paragraph.length > 0) flush();
			list ??= { type, items: [] };
			list.items.push(item[1]);
			continue;
		}
		if (list && /^\s/.test(raw)) {
			list.items[list.items.length - 1] += ` ${line.trim()}`;
			continue;
		}
		if (list) flush();
		paragraph.push(line.trim());
	}
	flush();
	return blocks;
}

// Whether a text for `when` is shown in the state the flags describe.
export function shownIn(when: Case | null | undefined, flags: Flags): boolean {
	switch (when) {
		case undefined:
		case null:
			return true;
		case 'stage2':
			return flags.stage2;
		case 'no-stage2':
			return !flags.stage2;
		case 'configured':
			return flags.configured;
		case 'unconfigured':
			return !flags.configured;
		case 'fallback':
			return flags.configured && !flags.stage2;
		case 'records':
			return flags.stage2 || !flags.configured;
	}
}

export type Flags = { stage2: boolean; configured: boolean };

// The blocks for one state of the instance: what is for another state is dropped, and so is a list
// that has no item left.
export function keepFor(blocks: Block[], flags: Flags): Block[] {
	const wanted = (when: Case | null | undefined): boolean => shownIn(when, flags);
	const out: Block[] = [];
	for (const block of blocks) {
		if (block.type === 'heading') out.push(block);
		else if (block.type === 'p') {
			if (wanted(block.when)) out.push(block);
		} else {
			const items = block.items.filter((_, i) => wanted(block.whens?.[i]));
			if (items.length > 0) out.push({ type: block.type, items });
		}
	}
	return out;
}
