// Every page of the documentation as Markdown, beside its HTML: /start/install/index.md
import { getCollection } from 'astro:content';
import type { APIContext } from 'astro';
import { entryToSimpleMarkdown } from '../../node_modules/starlight-llms-txt/entryToSimpleMarkdown';

export async function getStaticPaths() {
	const pages = await getCollection('docs');
	return pages.map((entry) => ({ params: { page: `${entry.id}/index` }, props: { entry } }));
}
export async function GET(context: APIContext) {
	const { entry } = context.props;
	const text = await entryToSimpleMarkdown(entry, context, false);
	return new Response(`# ${entry.data.title}\n\n> ${entry.data.description}\n\n${text}`);
}
