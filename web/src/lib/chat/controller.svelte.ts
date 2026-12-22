// The chat of the signed in user, for the chat screens: opened when a chat screen is, closed when
// the last one goes or the user changes, with the socket and the sync that keep it fresh. The
// screens read `state` and call `chat`; nothing else holds a Chat, so a sign out has one place to
// stop. Bound to the user id: a Chat of one user is never handed to another.
import type { Chat } from './conversations.ts';
import type { ChatSocket } from './socket.ts';
import { refreshMe } from '#lib/auth/session.svelte.ts';

export type ControllerState = {
	userId: string | null;
	status: 'idle' | 'loading' | 'ready' | 'no_device' | 'failed';
	message: string;
	// Raised on every change the chat reports, so a screen reading it reloads.
	version: number;
};

export const chatState: ControllerState = $state({
	userId: null,
	status: 'idle',
	message: '',
	version: 0
});

let chat: Chat | null = null;
let socket: ChatSocket | null = null;
let unlisten: (() => void) | null = null;
let stopVisible: (() => void) | null = null;
let stopBackup: (() => Promise<void>) | null = null;
let turn: Promise<void> = Promise.resolve();
let loaded: typeof import('./conversations.ts') | null = null;
let runtime: typeof import('./runtime.ts') | null = null;

// The open chat of this user, for a screen that already saw the status `ready`.
export function openChat(userId: string): Chat {
	if (!chat || chat.userId !== userId || chat.isClosed) throw new Error('chat: closed');
	return chat;
}

// Brings the chat to match the user the screen sees (null: signed out). Calls are served in
// order, so a stop is never overtaken by a start that is still loading.
// `ownKeyWarning` is read at each add, live: the screen that opens the chat hands in the getter of
// the own key warning, which the chat code does not import itself.
export function syncChat(userId: string | null, ownKeyWarning?: () => boolean): Promise<void> {
	const next = turn.then(() => apply(userId, ownKeyWarning));
	turn = next.catch(() => {});
	return next;
}

async function apply(userId: string | null, ownKeyWarning?: () => boolean): Promise<void> {
	if (userId !== null && chatState.userId === userId && chat && !chat.isClosed) return;
	await halt();
	if (userId === null) return;
	chatState.userId = userId;
	chatState.status = 'loading';
	chatState.message = '';
	try {
		// The chat code and the wasm behind it load here, when a chat screen opens, and no
		// earlier: the layout of these screens is small and pulls nothing of it in.
		const [{ chatFor }, { attachSocket, socketUrl }, rt] = await Promise.all([
			import('./conversations.ts'),
			import('./socket.ts'),
			import('./runtime.ts')
		]);
		runtime = rt;
		const opened = await chatFor({ userId, ownKeyWarning });
		loaded = await import('./conversations.ts');
		chat = opened;
		unlisten = opened.onChange(() => {
			chatState.version += 1;
		});
		socket = attachSocket(opened, {
			url: socketUrl(location),
			checkSession: rt.sessionState,
			// A session ended, or an account scheduled for deletion: the signed in pages read GET /me and
			// show the sign in page or the one screen of the pending account.
			onEnd: (reason) => {
				if (reason !== 'signed_out' && reason !== 'pending_deletion') return;
				void refreshMe().catch(() => {});
			},
			onSettled: () => {
				chatState.version += 1;
			}
		});
		socket.start();
		const visible = () => {
			if (document.visibilityState !== 'visible') return;
			socket?.resume();
			void opened.sync().catch(() => {});
		};
		document.addEventListener('visibilitychange', visible);
		stopVisible = () => document.removeEventListener('visibilitychange', visible);
		chatState.status = 'ready';
		void opened.sync().catch(() => {});
		// The device that keeps the backup uploads it daily while the app is open (backup.ts).
		void import('./backup.ts').then((b) => {
			if (chat === opened) stopBackup = b.startBackupUpkeep(opened);
		});
	} catch (e) {
		chat = null;
		if ((e as { kind?: string }).kind === 'no_device') {
			chatState.status = 'no_device';
			chatState.message =
				'This browser is not set up for chats yet. Add it as a device in the device settings first.';
		} else {
			chatState.status = 'failed';
			chatState.message = 'The chat could not reach the server. Try again.';
		}
	}
}

async function halt(): Promise<void> {
	stopVisible?.();
	stopVisible = null;
	unlisten?.();
	unlisten = null;
	socket?.stop();
	socket = null;
	chat = null;
	await stopBackup?.();
	stopBackup = null;
	if (loaded) await loaded.closeChat();
	chatState.userId = null;
	chatState.status = 'idle';
}

// The sentence for a failure a screen caught.
export function sentence(e: unknown): string {
	return runtime ? runtime.chatSentence(e) : 'Something went wrong. Try again.';
}

// The sentence for a failure while making a group or adding to one, naming the person it is about.
export function groupFailure(e: unknown, names: Record<string, string>): string {
	return runtime ? runtime.groupSentence(e, names) : 'Something went wrong. Try again.';
}

// The sentence for a removal or a leave that failed.
export function memberFailure(e: unknown): string {
	return runtime ? runtime.memberSentence(e) : 'Something went wrong. Try again.';
}

export function genericSentence(): string {
	return runtime?.generic ?? 'Something went wrong. Try again.';
}

// The facts of a refusal by the chat itself, or null for any other failure.
export function refusalOf(e: unknown): { kind: string; users: string[]; reasons: string[] } | null {
	return runtime?.refusal(e) ?? null;
}

export async function lookupUser(name: string): Promise<{ id: string; name: string }> {
	runtime ??= await import('./runtime.ts');
	return runtime.lookup(name);
}

export function isNotFound(e: unknown): boolean {
	return runtime?.notFound(e) ?? false;
}
