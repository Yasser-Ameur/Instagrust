declare global {
	// The product name from product.toml, defined by vite.config.ts at build time (ADR-1).
	const __PRODUCT_NAME__: string;
	// SN_SOURCE_URL at build time, or the empty string: the footer's source link when /meta is down.
	const __SOURCE_URL__: string;

	namespace App {}
}

export {};
