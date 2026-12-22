import { replyText } from './notes.ts';

// What the thread screen needs of an open chat to send a message.
export type ReplyChat = {
	send(id: string, text: string): Promise<{ state: 'sent' | 'unknown' | 'failed' | string }>;
};

// Sends a reply. The quote of the note is the first line of the message text, so it is sealed with
// the reply; nothing about it goes anywhere else.
export const sendReply = (chat: ReplyChat, id: string, quote: string, typed: string) =>
	chat.send(id, replyText(quote, typed));
