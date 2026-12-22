import { describe, expect, it } from 'vitest';
import { httpUrl } from './safe-url.ts';

describe('httpUrl', () => {
	it('keeps http and https URLs', () => {
		expect(httpUrl('https://code.example.org/snd')).toBe('https://code.example.org/snd');
		expect(httpUrl('http://localhost:3000/src')).toBe('http://localhost:3000/src');
	});

	it('refuses other schemes, relative and broken values', () => {
		expect(httpUrl('javascript:alert(1)')).toBeNull();
		expect(httpUrl('data:text/html,x')).toBeNull();
		expect(httpUrl('/source')).toBeNull();
		expect(httpUrl('')).toBeNull();
		expect(httpUrl(undefined)).toBeNull();
		expect(httpUrl(null)).toBeNull();
	});
});
