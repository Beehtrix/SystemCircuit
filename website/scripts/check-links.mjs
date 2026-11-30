// Fails the build if any page in dist/ links to an internal page or asset that does not exist.
// Run after `npm run build`: `npm run check-links`.
import { readdir, readFile, stat } from 'node:fs/promises';
import { join, posix } from 'node:path';

const dist = new URL('../dist/', import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1');
const base = '/SystemCircuit/';

async function* htmlFiles(dir) {
	for (const entry of await readdir(dir, { withFileTypes: true })) {
		const path = join(dir, entry.name);
		if (entry.isDirectory()) yield* htmlFiles(path);
		else if (entry.name.endsWith('.html')) yield path;
	}
}

async function exists(target) {
	const rel = decodeURIComponent(target.slice(base.length));
	const candidates = rel === '' || rel.endsWith('/')
		? [join(dist, rel, 'index.html')]
		: [join(dist, rel), join(dist, rel, 'index.html'), join(dist, `${rel}.html`)];
	for (const c of candidates) {
		try {
			if ((await stat(c)).isFile()) return true;
		} catch {}
	}
	return false;
}

const broken = [];
let checked = 0;
for await (const file of htmlFiles(dist)) {
	const html = await readFile(file, 'utf8');
	for (const [, url] of html.matchAll(/\s(?:href|src)="([^"#?]+)[^"]*"/g)) {
		if (!url.startsWith('/')) continue; // external or relative (Starlight emits absolute internal links)
		checked++;
		if (!url.startsWith(base)) {
			broken.push(`${posix.normalize(file.slice(dist.length))}: ${url} (missing ${base} base path)`);
		} else if (!(await exists(url))) {
			broken.push(`${posix.normalize(file.slice(dist.length))}: ${url}`);
		}
	}
}

if (broken.length) {
	console.error(`Broken internal links (${broken.length}):`);
	for (const b of [...new Set(broken)]) console.error(`  ${b}`);
	process.exit(1);
}
console.log(`Checked ${checked} internal links: all resolve.`);
