// With the on screen keyboard open, the focused field shows in full and its form's submit control
// shows too whenever both fit in what the keyboard and the header leave; when they cannot both
// fit, the field wins and the submit is one scroll further down.
import { describe, expect, it } from 'vitest';
import { resized, revealScroll, type Span } from './reveal.ts';

const after = (span: Span, dy: number): Span => ({ top: span.top - dy, bottom: span.bottom - dy });
const inside = (span: Span, view: Span) => span.top >= view.top && span.bottom <= view.bottom;

describe('scrolling the focused field and its submit into what the keyboard leaves', () => {
	it('scrolls nothing when the field and the submit already show', () => {
		expect(
			revealScroll({ top: 53, bottom: 506 }, { top: 200, bottom: 244 }, { top: 300, bottom: 344 })
		).toBe(0);
	});

	it('brings a submit below the keyboard into view with the field, 8 px clear of the edges', () => {
		// Sign in at 844 x 390 with a 215 px keyboard: the measured case.
		const view = { top: 53, bottom: 175 };
		const field = { top: 131, bottom: 175 };
		const submit = { top: 191, bottom: 235 };
		const dy = revealScroll(view, field, submit);
		expect(dy).toBe(68);
		expect(inside(after(field, dy), { top: 61, bottom: 167 })).toBe(true);
		expect(inside(after(submit, dy), { top: 61, bottom: 167 })).toBe(true);
	});

	it('brings a field under the sticky header back below it, with its submit', () => {
		const view = { top: 53, bottom: 506 };
		const field = { top: 10, bottom: 54 };
		const submit = { top: 120, bottom: 164 };
		const dy = revealScroll(view, field, submit);
		expect(dy).toBe(-51);
		expect(inside(after(field, dy), view)).toBe(true);
		expect(inside(after(submit, dy), view)).toBe(true);
	});

	it('lets the field win when the field and the submit cannot both show, at the top of the room', () => {
		// The field goes to the top, 8 px clear, so the submit is as near as it can be: one scroll
		// away whenever the form allows it.
		const view = { top: 53, bottom: 175 };
		const field = { top: 100, bottom: 144 };
		const submit = { top: 300, bottom: 344 };
		const dy = revealScroll(view, field, submit);
		expect(dy).toBe(39);
		expect(inside(after(field, dy), view)).toBe(true);
		const room = view.bottom - view.top;
		expect(after(submit, dy).top).toBeLessThan(view.bottom + room);
		const low = { top: 300, bottom: 344 };
		expect(revealScroll(view, low, { top: 400, bottom: 444 })).toBe(239);
	});

	it('keeps a submit above the field as near when they cannot both show', () => {
		const view = { top: 53, bottom: 175 };
		const field = { top: 400, bottom: 444 };
		expect(revealScroll(view, field, { top: 100, bottom: 144 })).toBe(277);
	});

	it('shows the top of a field taller than the room', () => {
		const view = { top: 53, bottom: 175 };
		const field = { top: 300, bottom: 450 };
		expect(revealScroll(view, field, { top: 470, bottom: 514 })).toBe(247);
		expect(revealScroll(view, field, null)).toBe(247);
	});

	it('never scrolls the top of a tall field past the room by a fraction', () => {
		// The bio at 160 x 284 rotated: rounding outwards left its top 1 px above the room.
		const view = { top: 0, bottom: 72 };
		const field = { top: 40.5, bottom: 154.5 };
		const dy = revealScroll(view, field, { top: 200, bottom: 244 });
		expect(field.top - dy).toBeGreaterThanOrEqual(view.top);
	});

	it('narrows the margin when the field and the submit only just fit, the field side last', () => {
		const view = { top: 0, bottom: 100 };
		const field = { top: 150, bottom: 190 };
		const submit = { top: 202, bottom: 246 };
		const dy = revealScroll(view, field, submit);
		expect(dy).toBe(146);
		expect(inside(after(field, dy), view)).toBe(true);
		expect(inside(after(submit, dy), view)).toBe(true);
		// 12 px to spare: 8 above the field, where the browser's own scroll padding looks, and 4
		// below the submit.
		const roomier = { top: 0, bottom: 108 };
		expect(revealScroll(roomier, field, submit)).toBe(142);
	});

	it('works with a submit above the field', () => {
		const view = { top: 53, bottom: 300 };
		const submit = { top: 20, bottom: 64 };
		const field = { top: 200, bottom: 244 };
		const dy = revealScroll(view, field, submit);
		expect(inside(after(field, dy), view)).toBe(true);
		expect(inside(after(submit, dy), view)).toBe(true);
	});

	it('reveals a field alone when its form has no submit control', () => {
		expect(revealScroll({ top: 53, bottom: 300 }, { top: 400, bottom: 444 }, null)).toBe(152);
	});

	it('rounds a fractional scroll outwards so the spans show whole', () => {
		const view = { top: 53, bottom: 175.5 };
		const field = { top: 131.25, bottom: 175.25 };
		const submit = { top: 191.25, bottom: 235.25 };
		const dy = revealScroll(view, field, submit);
		expect(Number.isInteger(dy)).toBe(true);
		expect(inside(after(submit, dy), view)).toBe(true);
		expect(inside(after(field, dy), view)).toBe(true);
	});
});

describe('which resizes of the visual viewport ask for a reveal', () => {
	const portrait = { width: 390, height: 844 };

	it('answers a keyboard opening or closing', () => {
		expect(resized(portrait, { width: 390, height: 506 })).toBe(true);
		expect(resized({ width: 390, height: 506 }, portrait)).toBe(true);
	});

	it('answers a rotation', () => {
		expect(resized(portrait, { width: 844, height: 390 })).toBe(true);
	});

	it('leaves alone the browser toolbar showing or hiding while the user scrolls', () => {
		expect(resized(portrait, { width: 390, height: 788 })).toBe(false);
		expect(resized(portrait, portrait)).toBe(false);
	});

	it('draws the line at a fifth of the height: 149 of 750 px is a toolbar, 151 a keyboard', () => {
		const tall = { width: 400, height: 750 };
		expect(resized(tall, { width: 400, height: 601 })).toBe(false);
		expect(resized(tall, { width: 400, height: 599 })).toBe(true);
	});

	it('answers a keyboard at 200 percent zoom, where it is under 150 CSS px', () => {
		// 844 x 390 at 200 percent is 422 x 195; a 55 percent keyboard leaves 88 px.
		expect(resized({ width: 422, height: 195 }, { width: 422, height: 88 })).toBe(true);
		// The 422 x 260 case: a 140 px keyboard cut the caption's top.
		expect(resized({ width: 422, height: 260 }, { width: 422, height: 120 })).toBe(true);
		// The toolbar there, 28 CSS px, is still left alone.
		expect(resized({ width: 422, height: 195 }, { width: 422, height: 167 })).toBe(false);
	});
});
