// Test support: the code comparison of a link (Revision 77) run to the end between the two faked
// browsers, so a test of what comes after it needs no repeat of the steps.
import type { ChatStore } from './store.ts';
import {
	acceptDigits,
	lookForHello,
	readReveal,
	sayHello,
	type LinkIO,
	type LinkOffer,
	type LinkTarget
} from './history.ts';
import type { LinkWorld } from './link-fakes.ts';

export async function agreeWith(
	t: { w: LinkWorld; offer: LinkOffer; io: LinkIO; store?: ChatStore },
	target: LinkTarget
): Promise<LinkTarget> {
	await sayHello(t.w.chat, target, t.io);
	await t.w.onB(() => lookForHello(t.offer, t.io));
	const digits = await readReveal(t.w.chat, target, t.io);
	if (digits !== t.offer.digits) throw new Error('the two screens show other digits');
	acceptDigits(target);
	return target;
}
