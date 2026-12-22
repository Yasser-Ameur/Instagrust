import { describe, expect, it } from 'vitest';
import { productName } from './product-name.mjs';

describe('productName', () => {
	it('reads the top level name', () => {
		expect(productName('name = "Example"\n')).toBe('Example');
		expect(productName('  name="Example"   # the product\r\n')).toBe('Example');
	});

	it('ignores a name inside a table', () => {
		expect(productName('name = "Top"\n[web]\nname = "Other"\n')).toBe('Top');
		expect(() => productName('[web]\nname = "Other"\n')).toThrow();
	});

	it('refuses a missing, empty, repeated or malformed name', () => {
		expect(() => productName('')).toThrow();
		expect(() => productName('name = ""\n')).toThrow();
		expect(() => productName('name = "A"\nname = "B"\n')).toThrow();
		expect(() => productName("name = 'A'\n")).toThrow();
		expect(() => productName('name = "A\\"B"\n')).toThrow();
	});
});
