// Every link within the built site must lead to a page, a file and a heading that are there.
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join, posix } from 'node:path';
import { fileURLToPath } from 'node:url';
import { base, preview, site } from '../site.mjs';

const dist = fileURLToPath(new URL('../dist/', import.meta.url));
const home = new URL(base, site).href;
const files = readdirSync(dist, { recursive: true }).map((f) => f.replaceAll('\\', '/'));
const anchors = new Map();
const ids = (file) => {
	if (!anchors.has(file)) anchors.set(file, new Set([...readFileSync(join(dist, file), 'utf8').matchAll(/\sid="([^"]+)"/g)].map((m) => m[1])));
	return anchors.get(file);
};
let links = 0;
const broken = [];
function check(from, target) {
	// The page for wrong addresses names itself in its head, and is no page of the site.
	if (from === '404.html' && target === `${home}404/`) return;
	links++;
	const url = new URL(target.replaceAll('&amp;', '&'), new URL(from, home));
	if (url.origin !== new URL(home).origin) return;
	if (!url.pathname.startsWith(base)) return broken.push(`${from}: ${target} leaves the site`);
	const path = decodeURIComponent(url.pathname.slice(base.length));
	const file = path === '' || path.endsWith('/') ? posix.join(path, 'index.html') : path;
	if (!existsSync(join(dist, file)) || !/\.\w+$/.test(file)) return broken.push(`${from}: ${target} is not there`);
	const id = decodeURIComponent(url.hash.slice(1));
	if (id && file.endsWith('.html') && !ids(file).has(id)) broken.push(`${from}: ${target} has no such heading`);
}
check('', home + preview.path);
for (const file of files) {
	if (file.endsWith('.html')) {
		const html = readFileSync(join(dist, file), 'utf8');
		for (const m of html.matchAll(/\s(?:href|src)="([^"]+)"/g)) if (!/^(data|mailto|javascript):/.test(m[1])) check(file.replace(/index\.html$/, ''), m[1]);
		for (const tag of ['property="og:image"', 'name="twitter:image"']) {
			if (!html.includes(`<meta ${tag} content="${home}${preview.path}"`)) broken.push(`${file}: missing social image for ${tag}`);
		}
	} else if (/\.(md|txt)$/.test(file)) {
		for (const m of readFileSync(join(dist, file), 'utf8').matchAll(/\]\((https?:[^)\s]+)\)/g)) check(file, m[1]);
	}
}
console.log(`${links} links in ${files.filter((f) => /\.(html|md|txt)$/.test(f)).length} files`);
if (broken.length) { console.error(broken.join('\n')); process.exit(1); }
