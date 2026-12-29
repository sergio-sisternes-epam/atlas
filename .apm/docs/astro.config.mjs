// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import sitemap from '@astrojs/sitemap';
import starlightLinksValidator from 'starlight-links-validator';
import starlightLlmsTxt from 'starlight-llms-txt';
import { SITE_ORIGIN, rebaseLinksIntegration, resolveDocsEnv } from './src/lib/versioning.mjs';

// Versioned builds: DOCS_CHANNEL (stable, historical, next or preview),
// DOCS_VERSION (default v0.15), DOCS_BASE (derived from the channel) and the
// legacy DOCS_IS_LATEST. /atlas/ serves the newest release; /atlas/vX.Y/,
// /atlas/next/ and /atlas/preview/vX.Y/ are separate builds assembled into one
// Pages site. See src/lib/versioning.mjs and the Versioned docs page.
const docs = resolveDocsEnv(process.env);
// Unreleased channels must not compete with the stable docs in search engines.
const unreleased = docs.channel === 'next' || docs.channel === 'preview';

// The site lives under .apm/docs on purpose: APM never copies .apm/ into a
// consumer when it installs the Atlas skill, so the docs cannot leak.
export default defineConfig({
	site: SITE_ORIGIN,
	base: docs.base,
	trailingSlash: 'always',
	integrations: [
		// Content links are written as /atlas/...; snapshot builds rewrite them to their own base.
		rebaseLinksIntegration(docs.base),
		sitemap(),
		starlight({
			title: 'Atlas',
			description:
				'Atlas is a distributed Semantic Knowledge Network built on Git and Markdown, with a store contract and a deterministic CLI that keep agents inside pre-defined, extensible domains.',
			logo: {
				light: './src/assets/atlas-mark.svg',
				dark: './src/assets/atlas-mark-on-dark.svg',
				alt: 'Atlas',
				replacesTitle: false,
			},
			favicon: '/favicon.svg',
			head: unreleased ? [{ tag: 'meta', attrs: { name: 'robots', content: 'noindex, follow' } }] : [],
			defaultLocale: 'root',
			locales: {
				root: { label: 'English', lang: 'en-GB' },
			},
			social: [
				{ icon: 'github', label: 'GitHub', href: 'https://github.com/sergio-sisternes-epam/atlas' },
			],
			editLink: {
				baseUrl: 'https://github.com/sergio-sisternes-epam/atlas/edit/main/.apm/docs/',
			},
			lastUpdated: false,
			credits: false,
			pagination: true,
			tableOfContents: { minHeadingLevel: 2, maxHeadingLevel: 3 },
			customCss: ['./src/styles/atlas-tokens.css', './src/styles/starlight-atlas.css'],
			components: {
				Footer: './src/components/Footer.astro',
				SocialIcons: './src/components/SocialIcons.astro',
				Banner: './src/components/Banner.astro',
			},
			expressiveCode: {
				themes: ['github-dark', 'github-light'],
				// The bundled markdown grammar lazily embeds elixir-heex, which Shiki does not ship as a
				// standalone language; alias it so markdown fences highlight without build warnings.
				shiki: { langAlias: { 'elixir-heex': 'html' } },
				styleOverrides: {
					borderRadius: '0.5rem',
					borderWidth: '1px',
					codeFontSize: '0.875rem',
					codeLineHeight: '1.5',
					frames: { shadowColor: 'transparent' },
				},
				frames: { showCopyToClipboardButton: true },
			},
			plugins: [
				starlightLinksValidator({
					errorOnRelativeLinks: false,
					errorOnLocalLinks: true,
				}),
				starlightLlmsTxt({
					description:
						'Atlas is a distributed Semantic Knowledge Network built from Git repositories and Markdown. A store contract (CONTRACT.json) and a deterministic Python CLI (compile, recall, ingest, evidence, mv, jdex) keep agents inside pre-defined, extensible domains.',
					customSets: [
						{
							label: 'Concepts',
							description: 'Why Atlas exists, extensibility, the SGM(R) layers, raw evidence, JDex, mesh privacy and fleet policy.',
							paths: ['concepts/**'],
						},
						{
							label: 'CLI reference',
							description: 'Every Atlas CLI command, option, output and exit code.',
							paths: ['reference/**'],
						},
					],
				}),
			],
			sidebar: [
				{
					label: 'Start here',
					items: [
						{ label: 'Install Atlas', slug: 'getting-started/install' },
						{ label: 'Quickstart', slug: 'getting-started/quickstart' },
						{ label: 'Use Atlas from an agent', slug: 'getting-started/agent-sessions' },
					],
				},
				{
					label: 'Concepts',
					items: [
						{ label: 'Why Atlas exists', slug: 'concepts/why-atlas' },
						{ label: 'How Atlas works', slug: 'concepts/how-atlas-works' },
						{ label: 'Extensibility', slug: 'concepts/extensibility' },
						{ label: 'SGM(R) memory layers', slug: 'concepts/memory-layers' },
						{ label: 'The store contract', slug: 'concepts/store-contract' },
						{ label: 'Raw evidence and provenance', slug: 'concepts/raw-evidence' },
						{ label: 'JDex numbering', slug: 'concepts/jdex' },
						{ label: 'Mesh and privacy', slug: 'concepts/mesh-and-privacy' },
						{ label: 'Fleet policy', slug: 'concepts/fleet-policy' },
						{ label: 'Compile and recall', slug: 'concepts/compile-and-recall' },
					],
				},
				{
					label: 'Guides',
					items: [
						{ label: 'Mount and organise stores', slug: 'guides/organise-stores' },
						{ label: 'Author knowledge', slug: 'guides/author-knowledge' },
						{ label: 'Capture raw evidence', slug: 'guides/capture-evidence' },
						{ label: 'Migrate to JDex', slug: 'guides/jdex-migration' },
						{ label: 'Federated recall', slug: 'guides/federated-recall' },
						{ label: 'CI compile gate', slug: 'guides/ci-compile-gate' },
						{ label: 'Agent and skill integration', slug: 'guides/agent-integration' },
						{ label: 'Optimise a store', slug: 'guides/optimise-a-store' },
						{ label: 'Upgrade a store', slug: 'guides/upgrade-a-store' },
					],
				},
				{
					label: 'Troubleshoot',
					items: [
						{ label: 'Runbook overview', slug: 'troubleshooting' },
						{ label: 'Compile failures', slug: 'troubleshooting/compile-failures' },
						{ label: 'Evidence, receipts and LFS', slug: 'troubleshooting/evidence-and-lfs' },
						{ label: 'Policy unknown', slug: 'troubleshooting/policy-unknown' },
						{ label: 'Moves and JDex', slug: 'troubleshooting/moves-and-jdex' },
					],
				},
				{
					label: 'Reference',
					items: [
						{ label: 'Overview', slug: 'reference' },
						{
							label: 'CLI commands',
							collapsed: false,
							items: [
								{ label: 'Conventions', slug: 'reference/cli' },
								{ label: 'atlas init', slug: 'reference/cli/init' },
								{ label: 'atlas store', slug: 'reference/cli/store' },
								{ label: 'atlas mount', slug: 'reference/cli/mount' },
								{ label: 'atlas auth', slug: 'reference/cli/auth' },
								{ label: 'atlas id and resolve', slug: 'reference/cli/id-and-resolve' },
								{ label: 'atlas compile / validate', slug: 'reference/cli/compile' },
								{ label: 'atlas recall', slug: 'reference/cli/recall' },
								{ label: 'atlas index', slug: 'reference/cli/engine-index' },
								{ label: 'atlas graph', slug: 'reference/cli/graph' },
								{ label: 'atlas ingest', slug: 'reference/cli/ingest' },
								{ label: 'atlas evidence', slug: 'reference/cli/evidence' },
								{ label: 'atlas mv', slug: 'reference/cli/mv' },
								{ label: 'atlas jdex', slug: 'reference/cli/jdex' },
								{ label: 'atlas schema', slug: 'reference/cli/schema' },
								{ label: 'atlas migrate and promote', slug: 'reference/cli/migrate-and-promote' },
								{ label: 'atlas memory-migrate', slug: 'reference/cli/memory-migrate' },
								{ label: 'atlas_optimise.py', slug: 'reference/cli/atlas-optimise' },
							],
						},
						{ label: 'Diagnostics', slug: 'reference/diagnostics' },
						{ label: 'Exit codes', slug: 'reference/exit-codes' },
						{ label: 'Environment variables', slug: 'reference/environment' },
						{ label: 'Host deployment and trust', slug: 'reference/deployment' },
						{ label: 'CONTRACT.json', slug: 'reference/contract' },
						{ label: 'atlas-mesh.json', slug: 'reference/atlas-mesh-json' },
						{ label: 'Page types and frontmatter', slug: 'reference/page-types' },
						{ label: 'Files and layout', slug: 'reference/files-and-layout' },
					],
				},
				{
					label: 'Project',
					collapsed: true,
					items: [
						{ label: 'Changelog', slug: 'project/changelog' },
						{ label: 'Contributing', slug: 'project/contributing' },
						{ label: 'Versioned docs', slug: 'project/versioned-docs' },
						{ label: 'Licence and credits', slug: 'project/licence-and-credits' },
					],
				},
			],
		}),
	],
});
