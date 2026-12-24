// Pages are written with links from the root, such as /start/install/, wherever the site is served.
// This puts the folder of the site in front in HTML, and the whole address in the text for LLMs.
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

export default function links() {
	let base = '/', site = '';
	return {
		name: 'links',
		hooks: {
			'astro:config:done': ({ config }) => {
				base = config.base.replace(/\/?$/, '/');
				site = new URL(base, config.site).href;
			},
			'astro:build:done': ({ dir }) => {
				const root = fileURLToPath(dir);
				const own = base.slice(1);
				for (const file of readdirSync(root, { recursive: true })) {
					const path = join(root, file);
					if (/\.html$/.test(file)) {
						const text = readFileSync(path, 'utf8');
						writeFileSync(path, text.replace(/(\s(?:href|src)=")\/(?!\/)([^"]*)/g, (all, head, rest) =>
							own && (rest.startsWith(own) || rest + '/' === own) ? all : head + base + rest));
					} else if (/\.(md|txt)$/.test(file)) {
						const text = readFileSync(path, 'utf8');
						writeFileSync(path, text.replace(/\]\(\/(?!\/)([^)\s]*)/g, (_, rest) =>
							`](${site}${own && rest.startsWith(own) ? rest.slice(own.length) : rest}`));
					}
				}
			},
		},
	};
}
