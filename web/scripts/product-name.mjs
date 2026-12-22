// Reads the product name from product.toml: exactly one top level line of the form
//   name = "<value>"   with an optional trailing # comment,
// where <value> is not empty and holds no quote or backslash (the rule of
// scripts/check-product-name.sh and crates/sn-core/build.rs). Lines inside a [table] are ignored.

const KEYED = /^\s*name\s*=/;
const VALID = /^\s*name\s*=\s*"([^"\\]+)"\s*(#.*)?$/;

/**
 * @param {string} toml
 * @returns {string}
 */
export function productName(toml) {
	const lines = toml.split(/\r?\n/);
	const firstTable = lines.findIndex((line) => /^\s*\[/.test(line));
	const top = firstTable === -1 ? lines : lines.slice(0, firstTable);
	const keyed = top.filter((line) => KEYED.test(line));
	const match = keyed.length === 1 ? VALID.exec(keyed[0]) : null;
	if (!match) {
		throw new Error('product.toml must hold exactly one top level line: name = "<value>"');
	}
	return match[1];
}
