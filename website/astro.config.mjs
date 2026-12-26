import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import starlightLlmsTxt from 'starlight-llms-txt';
import { dvnColours } from './scripts/colours.mjs';
import links from './scripts/links.mjs';
import { base, site } from './site.mjs';

const at = (path) => `${site}${base}${path}`;

export default defineConfig({
	site,
	base,
	trailingSlash: 'always',
	integrations: [
		starlight({
			title: 'dvn',
			description: 'Data versioning and version control for datasets. Keep every version of your data files and see which rows and columns changed.',
			logo: { light: './src/assets/logo-light.svg', dark: './src/assets/logo-dark.svg', replacesTitle: true, alt: 'dvn' },
			favicon: '/favicon.svg',
			head: [
				{ tag: 'meta', attrs: { property: 'og:image', content: at('dvn-share.png') } },
				{ tag: 'meta', attrs: { property: 'og:image:alt', content: 'Same row count, different data. dvn shows one patient removed, one changed and one added.' } },
				{ tag: 'meta', attrs: { name: 'twitter:card', content: 'summary_large_image' } },
			],
			social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/mgao6767/dvn' }],
			editLink: { baseUrl: 'https://github.com/mgao6767/dvn/edit/main/website/' },
			customCss: [
				'@fontsource-variable/bricolage-grotesque/index.css',
				'@fontsource-variable/instrument-sans/index.css',
				'@fontsource-variable/jetbrains-mono/index.css',
				'./src/styles/tokens.css',
				'./src/styles/docs.css',
			],
			components: { Pagination: './src/components/Pagination.astro' },
			expressiveCode: {
				plugins: [dvnColours()],
				themes: ['github-dark-default', 'github-light-default'],
				defaultProps: { overridesByLang: { 'sh,powershell,md': { frame: 'none', wrap: true } } },
				styleOverrides: {
					borderRadius: '10px', borderColor: 'var(--line)', codeBackground: 'var(--panel)',
					frames: { shadowColor: 'transparent', editorTabBarBackground: 'var(--panel)', editorTabBarBorderBottomColor: 'var(--line)', editorActiveTabBackground: 'var(--panel)', editorActiveTabIndicatorTopColor: 'transparent', editorActiveTabForeground: 'var(--muted)', editorBackground: 'var(--panel)', terminalBackground: 'var(--panel)', terminalTitlebarBackground: 'var(--panel)', terminalTitlebarBorderBottomColor: 'var(--line)' },
				},
			},
			sidebar: [
				{ label: 'Start here', items: ['start/what-is-dvn', 'start/install', 'start/first-project'] },
				{
					label: 'Everyday tasks',
					items: ['guide/see-changes', 'guide/go-back', 'guide/branches', 'guide/merging', 'guide/staging', 'guide/compare-two-files', 'guide/papers', 'guide/coauthors', 'guide/stata-sas-r-python', 'guide/keep-it-safe'],
				},
				{
					label: 'Recipes',
					items: [
						'recipes',
						{ label: 'Start keeping versions', collapsed: true, items: ['recipes/keep-versions-of-a-csv-file', 'recipes/stata-dta-version-history', 'recipes/replace-final-v2-copies', 'recipes/add-a-new-data-file', 'recipes/save-one-file-only', 'recipes/save-a-version-from-a-script', 'recipes/check-whether-data-changed'] },
						{ label: 'See what changed', collapsed: true, items: ['recipes/see-what-changed-in-a-csv-file', 'recipes/check-a-new-data-delivery', 'recipes/find-rows-a-script-dropped', 'recipes/find-changes-in-one-column', 'recipes/compare-datasets-with-many-columns'] },
						{ label: 'Compare two files', collapsed: true, items: ['recipes/compare-two-csv-files', 'recipes/compare-two-excel-files', 'recipes/compare-two-stata-dta-files', 'recipes/compare-two-spss-sav-files', 'recipes/compare-two-parquet-or-feather-files', 'recipes/compare-two-r-rds-files', 'recipes/check-two-files-are-identical', 'recipes/check-two-files-hold-the-same-table', 'recipes/compare-files-sorted-differently', 'recipes/compare-after-renaming-a-column', 'recipes/ignore-rounding-differences', 'recipes/look-inside-a-data-file'] },
						{ label: 'Go back', collapsed: true, items: ['recipes/undo-a-change-to-a-stata-dta-file', 'recipes/go-back-to-an-earlier-version', 'recipes/recover-a-deleted-data-file', 'recipes/undo-the-last-saved-version', 'recipes/list-versions-of-a-data-file'] },
						{ label: 'Papers and co-authors', collapsed: true, items: ['recipes/name-a-version-before-submitting', 'recipes/see-changes-since-submission', 'recipes/replication-package-folder', 'recipes/record-which-data-a-table-used', 'recipes/publish-a-dataset-on-a-website', 'recipes/share-a-repository-over-https'] },
						{ label: 'With Git', collapsed: true, items: ['recipes/track-data-alongside-a-git-repository', 'recipes/check-data-matches-the-code', 'recipes/compare-data-between-git-branches', 'recipes/data-of-a-git-tag', 'recipes/restore-data-after-git-clean'] },
						{ label: 'Look after the history', collapsed: true, items: ['recipes/free-disk-space', 'recipes/remove-a-participant-from-all-versions', 'recipes/check-stored-data-is-not-damaged', 'recipes/stop-tracking-a-file', 'recipes/rename-a-data-file', 'recipes/move-a-project-to-another-disk'] },
					],
				},
				{ label: 'Help', items: ['help/problems', 'help/questions', 'help/commands'] },
				'ai',
				{
					label: 'For developers',
					collapsed: true,
					items: ['how-it-works', 'interface', 'git', 'reference', 'format', 'protocol', 'measurements', 'changes'].map((page) => `developers/${page}`),
				},
			],
			plugins: [
				starlightLlmsTxt({
					projectName: 'dvn',
					description: 'dvn is a command-line program that keeps every version of large data files and shows which rows and columns changed between two versions of a CSV, SAS, Stata, R, Parquet or Excel file.',
					details: [
						'Rules for using it from a program or an agent:',
						'',
						'- Add `--json` to any command. It writes one object to a line and ends with one of the type `end`. If that line is missing, the answer is not complete.',
						'- Begin a comparison with `dvn diff --limit 0`, which only counts, and then ask for a part: `--changes 101:200`, `--only removed`, `--changed-in COLUMN`, `--columns A,B`.',
						'- Errors go to stderr with a name such as `pending-changes` and commands that can be run next. Never add `--force` without asking the user: it destroys changes that are not committed.',
						'- There is no pager, and only `stash -p` and `rebase -i` ask anything. dvn sends data to another repository only with `dvn push`, and it is no backup.',
						'',
						`Every page is also there as Markdown: put \`index.md\` behind its address, as in ${at('guide/see-changes/index.md')}.`,
						'',
						`- [For AI agents](${at('ai/index.md')}): the shortest way in, with a text for AGENTS.md`,
						`- [The interface](${at('developers/interface/index.md')}): all fields of --json, error names and exit codes`,
						`- [All commands](${at('help/commands/index.md')}): one line for each`,
					].join('\n'),
					customSets: [
						{ label: 'Guide', description: 'usage guide for people who analyse data', paths: ['start/**', 'guide/**', 'recipes/**', 'help/**'] },
						{ label: 'Interface', description: 'what programs can rely on', paths: ['ai', 'developers/interface', 'developers/git'] },
					],
					promote: ['start/what-is-dvn', 'ai', 'start/**', 'guide/**', 'recipes/**', 'help/**'],
					demote: ['developers/format', 'developers/protocol', 'developers/measurements', 'developers/changes'],
					exclude: ['developers/format', 'developers/protocol', 'developers/measurements', 'developers/changes', 'developers/how-it-works', 'developers/reference', 'help/questions'],
					customSelectors: { all: ['.sl-anchor-link'] },
				}),
			],
		}),
		links(),
	],
});
