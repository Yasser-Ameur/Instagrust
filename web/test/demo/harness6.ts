// What the demo run reads out of a browser: the pins the
// browser's chat store holds, the messages of its history, and the text of a QR code drawn on the
// page (read back from the picture, as a camera would). It reads, and `plant` adds one pin for a
// user no server knows, so a pin that reaches another browser can only have come in an archive. It is served beside the
// built app as /h/harness.js and is never part of the app build. The page's content security
// policy forbids evaluating strings, so each read is a function here and the demo names it.
import jsQR from 'jsqr';
import { chatFor, closeChat } from '#lib/chat/conversations.ts';
import { PINS, readPins } from '#lib/chat/pins.ts';
import { openStore } from '#lib/chat/store.ts';

// The history of every conversation: its id and the texts of the log, oldest first.
async function history(userId: string): Promise<Record<string, string[]>> {
	const chat = await chatFor({ userId }).catch((e: unknown) => {
		// A browser that is not a device yet has no history to read.
		if (String(e).includes('no_device')) return null;
		throw e;
	});
	if (!chat) return {};
	try {
		const out: Record<string, string[]> = {};
		for (const item of await chat.list()) {
			const { entries } = await chat.readLog(item.id, 500);
			out[item.id] = entries.map((e) => e.text);
		}
		return out;
	} finally {
		await closeChat();
	}
}

async function pins(userId: string): Promise<unknown> {
	const store = await openStore(userId);
	try {
		return await readPins(store);
	} finally {
		store.close();
	}
}

// Adds a pin for a made up user: no server can serve its key, so another browser holds it only if a
// link archive or a backup carried it.
async function plant(userId: string, id: string): Promise<unknown> {
	const store = await openStore(userId);
	try {
		const pins = await readPins(store);
		pins[id] = { identity_key: btoa(String.fromCharCode(...new Uint8Array(32).fill(7))), seq: 1 };
		await store.put(PINS, new TextEncoder().encode(JSON.stringify(pins)));
		return await readPins(store);
	} finally {
		store.close();
	}
}

// Draws the <svg> under `selector` at a size a camera would see and reads its QR code.
async function decode(selector: string): Promise<string | null> {
	const svg = document.querySelector(selector);
	if (!svg) return null;
	const url = URL.createObjectURL(
		new Blob([new XMLSerializer().serializeToString(svg)], { type: 'image/svg+xml' })
	);
	try {
		const image = new Image();
		image.src = url;
		await image.decode();
		const side = 1200;
		const canvas = document.createElement('canvas');
		canvas.width = side;
		canvas.height = side;
		const context = canvas.getContext('2d');
		if (!context) return null;
		context.drawImage(image, 0, 0, side, side);
		const frame = context.getImageData(0, 0, side, side);
		return jsQR(frame.data, side, side)?.data ?? null;
	} finally {
		URL.revokeObjectURL(url);
	}
}

async function run(
	name: 'history' | 'pins' | 'decode' | 'plant',
	userId: string,
	arg: string
): Promise<unknown> {
	if (name === 'pins') return pins(userId);
	if (name === 'decode') return decode(arg);
	if (name === 'plant') return plant(userId, arg);
	return history(userId);
}

(globalThis as { H?: unknown }).H = { run };
