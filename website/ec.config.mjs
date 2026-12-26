import { dvnColours } from './scripts/colours.mjs';

export default {
	plugins: [dvnColours()],
	themes: ['github-dark-default', 'github-light-default'],
	defaultProps: { overridesByLang: { 'sh,powershell,md': { frame: 'none', wrap: true } } },
	styleOverrides: {
		borderRadius: '10px', borderColor: 'var(--line)', codeBackground: 'var(--panel)',
		frames: { shadowColor: 'transparent', editorTabBarBackground: 'var(--panel)', editorTabBarBorderBottomColor: 'var(--line)', editorActiveTabBackground: 'var(--panel)', editorActiveTabIndicatorTopColor: 'transparent', editorActiveTabForeground: 'var(--muted)', editorBackground: 'var(--panel)', terminalBackground: 'var(--panel)', terminalTitlebarBackground: 'var(--panel)', terminalTitlebarBorderBottomColor: 'var(--line)' },
	},
};
