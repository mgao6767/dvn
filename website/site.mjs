// Where the site is served. With a domain of its own, base becomes '/'.
export const site = 'https://mgao6767.github.io';
export const base = '/dvn/';

// The front page and the guide share the same card when someone posts a link.
export const preview = { path: 'images/dvn.png', width: 1200, height: 630 };
const image = new URL(base + preview.path, site).href;
export const socialImage = [
	{ property: 'og:image', content: image },
	{ property: 'og:image:type', content: 'image/png' },
	{ property: 'og:image:width', content: String(preview.width) },
	{ property: 'og:image:height', content: String(preview.height) },
	{ property: 'og:image:alt', content: 'dvn logo' },
	{ name: 'twitter:image', content: image },
	{ name: 'twitter:image:alt', content: 'dvn logo' },
];
