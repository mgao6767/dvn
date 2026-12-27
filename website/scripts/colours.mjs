// Colours what dvn answers as a terminal does.
import { ExpressiveCodeAnnotation } from '@astrojs/starlight/expressive-code';
import { addClassName, h, select } from '@astrojs/starlight/expressive-code/hast';

const states = {
	added: 'add', same: 'add', written: 'add', removed: 'del', missing: 'del',
	modified: 'mark', other: 'mark', changed: 'mark', different: 'mark', skipped: 'mark',
};
const heads = {
	add: /^(clean:|same:|identical:|verified:|recovered:|initialised|tracking|committed|tagged|restored|reverted|wrote|on:)(?= |$)/,
	del: /^(damaged:|error\[[\w-]+\]:)(?= |$)/,
	mark: /^(pending:|different:|warning\[[\w-]+\]:)(?= |$)/,
	strong: /^(unchanged|not tracking|deleted|off:|on already:|off already:|removable:|removed:)(?= )/,
};
/** The same for a line that is not of diff or show. `before` is the head of its answer. */
function told(line, before) {
	const out = [];
	const mark = (found, name) => found && out.push([found.index, found.index + found[0].length, name]);
	for (const [name, start] of Object.entries(heads)) {
		const head = start.exec(line);
		if (!head) continue;
		mark(head, name === 'strong' ? name : `${name} strong`);
		if (/^(committed|unchanged|tagged|deleted|restored|reverted)$/.test(head[0])) {
			for (const id of line.matchAll(/\b[0-9a-f]{12}\b/g)) mark(id, 'mark');
		}
	}
	mark(/(?<=^tagged [0-9a-f]{12} as )\S+|(?<=^deleted the tag )\S+/.exec(line), 'strong');
	mark(/^ *[\d,]+ of [\d,]+ (files|commits) listed\. .*|(?<=^  )(added to \.gitignore: |whoever sees the Git |dvn\.lock and \.gitignore stay).*/.exec(line), 'soft');
	mark(/(?<=^  \w+ +\S.*  )\(not (in the lock|held here)\)$/.exec(line), 'soft');
	const commit = /^commit ([0-9a-f]{12})  (\S+Z)/.exec(line);
	if (commit) {
		out.push([7, 19, 'mark'], [21, 21 + commit[2].length, 'soft']);
		const tags = /(?<=  tags: ).*/.exec(line);
		mark(tags, 'strong');
	}
	if (commit || line.startsWith('committed ')) {
		for (const count of line.matchAll(/\b([\d,]+) (added|modified|removed)\b/g)) mark(count, count[1] === '0' ? 'soft' : states[count[2]]);
	}
	if (/^(committed|unchanged) /.test(line)) mark(/(?<=  on ).+$/.exec(line), 'strong');
	const state = /^  (\w+) {2,}\S/.exec(line);
	if (state && states[state[1]] && /^(pending|different|restored|reverted|on|off)/.test(before)) out.push([2, 2 + state[1].length, states[state[1]]]);
	const next = /^  ([a-z][\w ]*): +(?=(dvn|git|cd) )/i.exec(line);
	if (next && /^(error|warning|different|on)/.test(before)) out.push([next[0].length, line.trimEnd().length, next[1].startsWith('destroy') ? 'del' : 'strong']);
	return out;
}
/** The parts of each line that have a colour, as [first, end, name]. */
export function colours(lines) {
	const out = lines.map(() => []);
	const words = (line) => [...line.matchAll(/\S+(?: \S+)*/g)].map((m) => [m.index, m.index + m[0].length, m[0]]);
	let answer = false; // below the first line of a diff or show
	let table = null; // the columns that came or went, once the names were seen
	let marks = [];
	let head = ''; // the first line of an answer
	lines.forEach((line, i) => {
		const paint = (part, name) => out[i].push([part[0], part[1], name]);
		const all = [line.search(/\S/), line.trimEnd().length];
		if (/^\$ /.test(line) || line.trim() === '') { answer = false; table = null; marks = []; head = ''; return; }
		if (/^\S/.test(line)) head = line;
		const other = told(line, head);
		if (other.length) {
			if (/^\S/.test(line)) { answer = false; table = null; marks = []; }
			out[i].push(...other);
			return;
		}
		if (/^(added|removed)  /.test(line)) {
			answer = true; table = null; marks = [];
			return paint(all, line.startsWith('added') ? 'add strong' : 'del strong');
		}
		if (/^modified  /.test(line) || /^\S+  \w+( format)?  .*bytes$/.test(line)) {
			answer = true; table = null; marks = [];
			return paint(all, 'strong');
		}
		const parts = words(line);
		if (/^\s+!\s/.test(line)) {
			marks = parts.slice(1);
			paint(parts[0], 'strong');
			return marks.forEach((m) => paint(m, m[2] === '+++' ? 'add' : m[2] === '---' ? 'del' : 'strong'));
		}
		if (/^\s+#\s+(line|row)\s+@@/.test(line)) {
			table = { at: line.indexOf('@@'), marks };
			return parts.forEach((p) => paint(p, 'strong'));
		}
		if (answer && /^\s+(line|row)\s/.test(line) && parts.length > 1 && parts[0][2].length < 5) {
			table = { rows: true };
			return parts.forEach((p) => paint(p, 'strong'));
		}
		const mark = table?.at && /^\s+[\d,]+\s+[\d,]*\s*(-+>|---|\+\+\+)(\s|$)/.exec(line)?.[1];
		if (mark) {
			const whole = { '---': 'del', '+++': 'add' }[mark];
			for (const p of parts) {
				if (p[0] < table.at) paint(p, 'soft');
				else if (p[2] === mark && p[0] === table.at) paint(p, whole ?? 'mark');
				else if (whole) paint(p, whole);
				else if (p[2].includes(mark)) {
					const cut = p[0] + p[2].indexOf(mark);
					paint([p[0], cut], 'del');
					paint([cut + mark.length, p[1]], 'add');
				} else {
					const over = table.marks.find((m) => m[0] < p[1] && m[1] > p[0]);
					if (over) paint(p, over[2] === '+++' ? 'add' : over[2] === '---' ? 'del' : 'plain');
				}
			}
			return;
		}
		if (table?.rows && /^\s+[\d,]+\s/.test(line)) return paint(parts[0], 'soft');
		if (answer && /^ {2}/.test(line)) paint(all, 'soft');
	});
	return out;
}

class Colour extends ExpressiveCodeAnnotation {
	constructor(name, columnStart, columnEnd) {
		super({ inlineRange: { columnStart, columnEnd } });
		this.name = name;
	}
	render({ nodesToTransform }) {
		return nodesToTransform.map((node) => {
			const span = h('span', node);
			for (const name of this.name.split(' ')) addClassName(span, `dvn-${name}`);
			return span;
		});
	}
}
export const dvnColours = () => ({
	name: 'dvn colours',
	hooks: {
		// Without this, words such as "for" in an answer look like code.
		preprocessLanguage: ({ codeBlock }) => { if (codeBlock.language === 'console') codeBlock.language = 'text'; },
		// Prefer a slash to a break within a URL. The copy button still gets the original line.
		postprocessRenderedLine: ({ codeBlock, line, renderData }) => {
			if (!['sh', 'powershell'].includes(codeBlock.language) || !line.text.includes('https://')) return;
			const code = select('.code', renderData.lineAst);
			const command = line.text.match(/^(\w+)( .+)$/);
			if (!code || !command) return;
			const parts = command[2].split(/(?<=\w\/)/);
			code.children = [h('span', command[1]), h('span', parts.flatMap((part, i) => i ? [h('wbr'), part] : [part]))];
		},
		annotateCode: ({ codeBlock }) => {
			if (codeBlock.language !== 'text') return;
			const lines = codeBlock.getLines();
			colours(lines.map((line) => line.text)).forEach((parts, i) =>
				parts.forEach(([from, to, name]) => lines[i].addAnnotation(new Colour(name, from, to))));
		},
	},
});
