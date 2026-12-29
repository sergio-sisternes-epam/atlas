// Shared helpers for the dependency-free docs checks.
import { readdirSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveDocsEnv } from '../src/lib/versioning.mjs';
import { assertRealDir, realDirIfPresent } from './real-dir.mjs';

export const SITE_DIR = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const DIST_DIR = join(SITE_DIR, 'dist');
// Matches the base the site was built with (see astro.config.mjs).
export const BASE = resolveDocsEnv(process.env).base;
export const TEXT_EXT = /\.(md|mdx|astro|ts|mjs|js|css|json|svg|html|txt|xml|yml|yaml)$/i;

/** Every regular file under `dir`, skipping dependency and build caches. */
export function walk(dir, skip = new Set(['node_modules', '.astro', 'dist'])) {
	const root = assertRealDir(dir);
	const out = [];
	for (const entry of readdirSync(root, { withFileTypes: true })) {
		if (skip.has(entry.name)) continue;
		const full = join(root, entry.name);
		if (entry.isDirectory()) out.push(...walk(full, skip));
		else if (entry.isFile()) out.push(full);
	}
	return out;
}

export function rel(file) {
	return relative(SITE_DIR, file).split('\\').join('/');
}

/** 1-based line number of `index` inside `text`. */
export function lineOf(text, index) {
	let line = 1;
	for (let i = 0; i < index && i < text.length; i += 1) if (text.charCodeAt(i) === 10) line += 1;
	return line;
}

export function requireDist() {
	try {
		if (realDirIfPresent(DIST_DIR)) return;
		console.error(`dist not found at ${DIST_DIR}; run "npm run build" first.`);
	} catch (error) {
		console.error(/** @type {Error} */ (error).message);
	}
	process.exit(2);
}

/** Map a site URL path (under BASE) to the candidate dist files that would serve it. */
export function distCandidates(urlPath) {
	if (!urlPath.startsWith(BASE)) return [];
	const inner = decodeURIComponent(urlPath.slice(BASE.length));
	const clean = inner.replace(/\/+$/, '');
	if (clean === '') return [join(DIST_DIR, 'index.html')];
	return [join(DIST_DIR, clean), join(DIST_DIR, clean, 'index.html'), join(DIST_DIR, `${clean}.html`)];
}

/** Site URL path a dist HTML file is served at. */
export function urlForDistFile(file) {
	const r = relative(DIST_DIR, file).split('\\').join('/');
	if (r === 'index.html') return BASE;
	if (r.endsWith('/index.html')) return BASE + r.slice(0, -'index.html'.length);
	return BASE + r;
}
