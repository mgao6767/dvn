import { dvnColours } from './scripts/colours.mjs';

export default {
	plugins: [dvnColours()],
	themes: ['github-dark-default', 'github-light-default'],
	defaultProps: { overridesByLang: { 'sh,powershell,md': { frame: 'none', wrap: true } } },
	styleOverrides: {
		borderRadius: '0px', borderColor: 'var(--line)', codeBackground: 'var(--terminal)',
		frames: { shadowColor: 'transparent', editorTabBarBackground: 'var(--raised)', editorTabBarBorderBottomColor: 'var(--line)', editorActiveTabBackground: 'var(--raised)', editorActiveTabIndicatorTopColor: 'transparent', editorActiveTabForeground: 'var(--soft)', editorBackground: 'var(--terminal)', terminalBackground: 'var(--terminal)', terminalTitlebarBackground: 'var(--raised)', terminalTitlebarBorderBottomColor: 'var(--line)' },
	},
};
