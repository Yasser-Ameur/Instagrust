// The chat client library, bundled for the demo run and served beside the built app.
// The demo drives the screens wherever one exists; where none does
// (a group of three, leaving a conversation) it calls the same library through `window.H.run`, in
// a page of the same origin, against the same browser store. It is never part of the app build.
// The page's content security policy forbids evaluating strings, so each action is a function
// here and the demo names it.
import { chatFor, closeChat, type Chat } from '#lib/chat/conversations.ts';
import { openStore } from '#lib/chat/store.ts';

type Names = Record<string, string>;
const actions = {
	// A conversation with the given users (one makes a direct conversation, more a group).
	start: (chat: Chat, arg: { ids: string[]; names: Names }) => chat.start(arg.ids, arg.names),
	leave: (chat: Chat, arg: { id: string }) => chat.leave(arg.id),
	sync: (chat: Chat) => chat.sync(),
	// `count` messages one after the other, to meet the server's send rate rule; the tally of
	// what each came back as.
	burst: async (chat: Chat, arg: { id: string; count: number; prefix: string }) => {
		await chat.acknowledgeStatement();
		const tally: Record<string, number> = {};
		for (let i = 0; i < arg.count; i++) {
			const out = await chat.send(arg.id, `${arg.prefix}-${i}`);
			tally[out.state] = (tally[out.state] ?? 0) + 1;
		}
		return tally;
	}
};
type Action = keyof typeof actions;

async function run(name: Action, userId: string, arg: unknown): Promise<unknown> {
	const chat = await chatFor({ userId });
	try {
		const out: unknown = await (actions[name] as (c: Chat, a: never) => unknown)(
			chat,
			arg as never
		);
		return out ?? null;
	} finally {
		await closeChat();
	}
}

// Writes fields into the stored record of a conversation of this browser, for the layout
// measure: it puts a warning or a stuck mark where the chat itself would, with no server effect.
async function plant(userId: string, id: string, patch: Record<string, unknown>): Promise<void> {
	const store = await openStore(userId);
	try {
		const bytes = await store.get(`conv:${id}`);
		if (!bytes) throw new Error('no such record');
		const record = { ...JSON.parse(new TextDecoder().decode(bytes)), ...patch };
		await store.put(`conv:${id}`, new TextEncoder().encode(JSON.stringify(record)));
	} finally {
		store.close();
	}
}

(globalThis as { H?: unknown }).H = { run, plant };
