// Turns the documents of the repository into pages of the website, so that each is written once.
import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { posix } from 'node:path';
import { fileURLToPath } from 'node:url';
import sharp from 'sharp';
import { preview } from '../site.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const out = fileURLToPath(new URL('../src/content/docs/developers/', import.meta.url));
const images = fileURLToPath(new URL('../public/images/', import.meta.url));
const github = 'https://github.com/mgao6767/dvn/blob/main/';

const pages = [
	['docs/interface.md', 'interface', 'The interface', 'What scripts, programs and AI agents can rely on: options, JSON, errors and exit codes.'],
	['docs/git.md', 'git', 'dvn and Git', 'How dvn.lock ties each Git commit to its data, what the hooks do, and how conflicts are solved.'],
	['docs/guide.md', 'reference', 'Reference', 'How each command behaves, all options, file formats, limits and recovery.'],
	['FORMAT.md', 'format', 'Repository format', 'What dvn writes to the disk, byte by byte.'],
	['docs/protocol.md', 'protocol', 'The protocol', 'What two dvn programs say to each other when a repository is on another machine.'],
	['benchmarks/README.md', 'measurements', 'Measurements', 'Speed and storage on generated tables, with the commands that repeat them.'],
	['CHANGELOG.md', 'changes', 'Changes', 'What is new in each version.'],
];
const site = new Map(pages.map(([file, slug]) => [file, `/developers/${slug}/`]));
site.set('README.md', '/');

/** Links between the documents become links between pages. Everything else is on GitHub. */
function link(target, from) {
	if (/^(https?:|mailto:|#)/.test(target)) {
		const own = target.startsWith(github) ? target.slice(github.length) : null;
		return own === null ? target : link('/' + own, from);
	}
	const [path, anchor] = target.split('#');
	const file = path.startsWith('/') ? path.slice(1) : posix.join(posix.dirname(from), path);
	const page = site.get(file);
	return (page ?? github + file) + (anchor ? `#${anchor}` : '');
}

function write(slug, title, description, source, body) {
	const head = { title, description, editUrl: github.replace('/blob/', '/edit/') + source };
	const yaml = Object.entries(head).map(([k, v]) => `${k}: ${JSON.stringify(v)}`).join('\n');
	const text = body
		.replace(/\]\(([^)\s]+)\)/g, (_, to) => `](${link(to, source)})`)
		.replace(/^> \[!(NOTE|IMPORTANT|TIP|WARNING)\]\n((?:>.*\n?)+)/gm, (_, kind, lines) =>
			`:::${{ NOTE: 'note', IMPORTANT: 'caution', TIP: 'tip', WARNING: 'danger' }[kind]}\n${lines.replace(/^> ?/gm, '')}\n:::\n`);
	writeFileSync(`${out}${slug}.md`, `---\n${yaml}\n---\n\n${text.trim()}\n`);
}
const read = (file) => readFileSync(root + file, 'utf8').replaceAll('\r\n', '\n');

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
cpSync(root + 'docs/images', images, { recursive: true });
const logo = await sharp(root + 'website/src/assets/logo-light.svg', { density: 144 }).png().toBuffer();
await sharp({ create: { width: preview.width, height: preview.height, channels: 3, background: 'white' } })
	.composite([{ input: logo }])
	.png()
	.toFile(root + 'website/public/' + preview.path);

for (const [file, slug, title, description] of pages) {
	const text = read(file);
	if (!text.startsWith('# ')) throw new Error(`${file} does not begin with a title`);
	write(slug, title, description, file, text.replace(/^# .*\n/, ''));
}

// Render the README's comparison on the homepage and in the guide.
const readme = read('README.md');
const comparison = readme.match(/^\| Compare \|.*\n(?:\|.*\n)+/m)?.[0];
if (!comparison) throw new Error('Missing tool comparison in README.md');
writeFileSync(new URL('../src/components/ComparisonTable.md', import.meta.url),
	comparison.replaceAll('src="docs/images/', 'src="/images/'));

// The README explains how dvn works. Its diagram is drawn by GitHub only.
const how = /<summary><b>The details<\/b><\/summary>\s*<br>\n([\s\S]*?)<\/details>/.exec(readme);
if (!how) throw new Error('README.md has no section with the details any more');
write('how-it-works', 'How it works', 'Cutting, naming, storing, publishing, reading back and comparing.', 'README.md',
	'dvn cuts each file into pieces, stores every different piece once, and remembers which pieces make up which version.\n'
	+ how[1].replace(/^\*\*(.+?)\.\*\* /gm, '## $1\n\n'));
