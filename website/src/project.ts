import changes from '../../CHANGELOG.md?raw';

export const github = 'https://github.com/mgao6767/dvn';
export const release = changes.match(/^## (\d+\.\d+\.\d+) /m)?.[1];
export const navigation = [
	{ label: 'Guide', href: '/start/what-is-dvn/', sections: ['start', 'guide'] },
	{ label: 'Tutorials', href: '/tutorials/', sections: ['tutorials'] },
	{ label: 'Recipes', href: '/recipes/', sections: ['recipes'] },
	{ label: 'Commands', href: '/help/commands/', sections: ['help'] },
	{ label: 'Developers', href: '/developers/interface/', sections: ['developers'] },
	{ label: 'AI agents', href: '/ai/', sections: ['ai'] },
];
