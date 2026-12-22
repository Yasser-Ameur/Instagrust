// Links the footer shows after the source link, in order: the legal pages the operator writes
// (web/src/content/legal) and the form that reports illegal content without an account.
export const footerLinks: { href: string; label: string }[] = [
	{ href: '/legal/terms', label: 'Terms' },
	{ href: '/legal/privacy', label: 'Privacy' },
	{ href: '/legal/imprint', label: 'Imprint' },
	{ href: '/legal/contact', label: 'Contact' },
	{ href: '/report', label: 'Report illegal content' }
];
