// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

const repo = 'https://github.com/Manish0Jha/SystemCircuit';

// GitHub Pages project site: https://manish0jha.github.io/SystemCircuit/
// Internal links in the content include the `/SystemCircuit/` base, so changing `base` (e.g. for a
// custom domain served at "/") also requires rewriting those links.
const site = 'https://manish0jha.github.io';
const base = '/SystemCircuit';

export default defineConfig({
	site,
	base,
	trailingSlash: 'always',
	integrations: [
		starlight({
			title: 'SystemCircuit',
			description:
				'Open-source critical-path analysis for distributed systems: find which operations set your latency, compare releases, and test fixes before you ship them.',
			logo: { src: './src/assets/logo.svg', replacesTitle: false },
			favicon: '/favicon.svg',
			social: [{ icon: 'github', label: 'GitHub', href: repo }],
			editLink: { baseUrl: `${repo}/edit/main/website/` },
			lastUpdated: true,
			customCss: ['@fontsource-variable/archivo', './src/styles/theme.css'],
			components: {
				Footer: './src/components/Footer.astro',
				Hero: './src/components/Hero.astro',
			},
			sidebar: [
				{
					label: 'Start here',
					items: [
						{ label: 'What is SystemCircuit?', slug: 'start/introduction' },
						{ label: 'Quickstart', slug: 'start/quickstart' },
						{ label: 'Install', slug: 'start/installation' },
					],
				},
				{
					label: 'Learn',
					items: [
						{ label: 'Core concepts', slug: 'learn/concepts' },
						{ label: 'Critical path and slack', slug: 'learn/critical-path' },
						{ label: 'Comparing runs', slug: 'learn/comparing-runs' },
						{ label: 'What-if simulation', slug: 'learn/simulation' },
						{ label: 'Controlled experiments', slug: 'learn/experiments' },
						{ label: 'Architecture', slug: 'learn/architecture' },
						{ label: 'Glossary', slug: 'learn/glossary' },
					],
				},
				{
					label: 'How-to guides',
					items: [
						{ label: 'Import traces', slug: 'guides/import-traces' },
						{ label: 'Import vendor exports', slug: 'guides/vendor-imports' },
						{ label: 'Explore a trace', slug: 'guides/web-explorer' },
						{ label: 'Compare two releases', slug: 'guides/compare-releases' },
						{ label: 'Plan a language migration', slug: 'guides/language-migration' },
						{ label: 'Gate regressions in CI', slug: 'guides/ci-regression-gate' },
						{ label: 'Simulate a fix', slug: 'guides/what-if-simulation' },
						{ label: 'Run the server', slug: 'guides/run-the-server' },
						{ label: 'Secure the server', slug: 'guides/secure-the-server' },
						{ label: 'Use cloud storage', slug: 'guides/cloud-storage' },
						{ label: 'Ingest from a message bus', slug: 'guides/worker-and-event-buses' },
						{ label: 'Run in Docker', slug: 'guides/docker' },
						{ label: 'Deploy on Kubernetes', slug: 'guides/kubernetes-helm' },
						{ label: 'Instrument with the SDKs', slug: 'guides/instrument-with-sdks' },
					],
				},
				{
					label: 'Reference',
					items: [
						{ label: 'CLI', slug: 'reference/cli' },
						{ label: 'Server configuration', slug: 'reference/server-configuration' },
						{ label: 'HTTP API', slug: 'reference/http-api' },
						{ label: 'Storage URIs', slug: 'reference/storage-uris' },
						{ label: 'Event bus URIs', slug: 'reference/event-bus-uris' },
						{ label: 'Lifecycle events', slug: 'reference/cloudevents' },
						{ label: 'Environment variables', slug: 'reference/environment-variables' },
						{ label: 'Cargo features', slug: 'reference/cargo-features' },
						{ label: 'Helm values', slug: 'reference/helm-values' },
						{ label: 'Data contracts', slug: 'reference/data-contracts' },
					],
				},
				{
					label: 'Operate',
					items: [
						{ label: 'Security model and limits', slug: 'operate/security' },
						{ label: 'Troubleshooting', slug: 'operate/troubleshooting' },
						{ label: 'FAQ', slug: 'operate/faq' },
						{ label: 'Project status', slug: 'operate/status' },
					],
				},
				{
					label: 'Compare',
					items: [
						{ label: 'Why SystemCircuit', slug: 'compare/why-systemcircuit' },
						{ label: 'Compared with other tools', slug: 'compare/alternatives' },
					],
				},
				{
					label: 'Contribute',
					items: [
						{ label: 'How to contribute', slug: 'contribute/overview' },
						{ label: 'Development setup', slug: 'contribute/development-setup' },
						{ label: 'Testing', slug: 'contribute/testing' },
						{ label: 'Writing docs', slug: 'contribute/documentation' },
						{ label: 'Governance and license', slug: 'contribute/governance' },
					],
				},
			],
		}),
	],
});
