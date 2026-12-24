import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import starlightLlmsTxt from 'starlight-llms-txt';
import { rdvColours } from './scripts/colours.mjs';
import links from './scripts/links.mjs';
import { base, site } from './site.mjs';

const at = (path) => `${site}${base}${path}`;

export default defineConfig({
	site,
	base,
	trailingSlash: 'always',
	integrations: [
		starlight({
			title: 'rdv',
			description: 'Version control for datasets. Keep every version of your data files and see which rows and columns changed.',
			logo: { light: './src/assets/logo-light.svg', dark: './src/assets/logo-dark.svg', replacesTitle: true, alt: 'rdv' },
			favicon: '/favicon.svg',
			social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/mgao6767/rdv' }],
			editLink: { baseUrl: 'https://github.com/mgao6767/rdv/edit/main/website/' },
			customCss: [
				'@fontsource-variable/bricolage-grotesque/index.css',
				'@fontsource-variable/instrument-sans/index.css',
				'@fontsource-variable/jetbrains-mono/index.css',
				'./src/styles/tokens.css',
				'./src/styles/docs.css',
			],
			components: { Pagination: './src/components/Pagination.astro' },
			expressiveCode: {
				plugins: [rdvColours()],
				themes: ['github-dark-default', 'github-light-default'],
				defaultProps: { overridesByLang: { 'sh,powershell,md': { frame: 'none', wrap: true } } },
				styleOverrides: {
					borderRadius: '10px', borderColor: 'var(--line)', codeBackground: 'var(--panel)',
					frames: { shadowColor: 'transparent', editorTabBarBackground: 'var(--panel)', editorTabBarBorderBottomColor: 'var(--line)', editorActiveTabBackground: 'var(--panel)', editorActiveTabIndicatorTopColor: 'transparent', editorActiveTabForeground: 'var(--muted)', editorBackground: 'var(--panel)', terminalBackground: 'var(--panel)', terminalTitlebarBackground: 'var(--panel)', terminalTitlebarBorderBottomColor: 'var(--line)' },
				},
			},
			sidebar: [
				{ label: 'Start here', items: ['start/what-is-rdv', 'start/install', 'start/first-project'] },
				{
					label: 'Everyday tasks',
					items: ['guide/see-changes', 'guide/go-back', 'guide/compare-two-files', 'guide/papers', 'guide/coauthors', 'guide/stata-sas-r-python', 'guide/keep-it-safe'],
				},
				{ label: 'Help', items: ['help/problems', 'help/questions', 'help/commands'] },
				'ai',
				{
					label: 'For developers',
					collapsed: true,
					items: ['how-it-works', 'interface', 'git', 'reference', 'format', 'measurements', 'changes'].map((page) => `developers/${page}`),
				},
			],
			plugins: [
				starlightLlmsTxt({
					projectName: 'rdv',
					description: 'rdv is a command-line program that keeps every version of large data files on the local disk and shows which rows and columns changed between two versions of a CSV, SAS, Stata, R, Parquet or Excel file.',
					details: [
						'Rules for using it from a program or an agent:',
						'',
						'- Add `--json` to any command. It writes one object to a line and ends with one of the type `end`. If that line is missing, the answer is not complete.',
						'- Begin a comparison with `rdv diff --limit 0`, which only counts, and then ask for a part: `--changes 101:200`, `--only removed`, `--changed-in COLUMN`, `--columns A,B`.',
						'- Errors go to stderr with a name such as `pending-changes` and commands that can be run next. Never add `--force` without asking the user: it destroys changes that are not committed.',
						'- There are no prompts and no pager. rdv does not copy data between computers and is no backup.',
						'',
						`Every page is also there as Markdown: put \`index.md\` behind its address, as in ${at('guide/see-changes/index.md')}.`,
						'',
						`- [For AI agents](${at('ai/index.md')}): the shortest way in, with a text for AGENTS.md`,
						`- [The interface](${at('developers/interface/index.md')}): all fields of --json, error names and exit codes`,
						`- [All commands](${at('help/commands/index.md')}): one line for each`,
					].join('\n'),
					customSets: [
						{ label: 'Guide', description: 'usage guide for people who analyse data', paths: ['start/**', 'guide/**', 'help/**'] },
						{ label: 'Interface', description: 'what programs can rely on', paths: ['ai', 'developers/interface', 'developers/git'] },
					],
					promote: ['start/what-is-rdv', 'ai', 'start/**', 'guide/**', 'help/**'],
					demote: ['developers/format', 'developers/measurements', 'developers/changes'],
					exclude: ['developers/format', 'developers/measurements', 'developers/changes', 'developers/how-it-works', 'developers/reference', 'help/questions'],
					customSelectors: { all: ['.sl-anchor-link'] },
				}),
			],
		}),
		links(),
	],
});
