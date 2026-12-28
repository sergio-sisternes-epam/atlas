#!/usr/bin/env node
// Internal link and anchor check over the built site (dist/).
// Every <a href> and <img src> that stays on the site must resolve to a built
// file, and every #fragment must match an id on the target page.
// Exits 0 when everything resolves, 1 otherwise, 2 when dist is missing.
import { existsSync, readFileSync, statSync } from 'node:fs';
import { readManifest } from './versions.mjs';
import { SITE_ORIGIN, isCrossVersionRoot } from '../src/lib/versioning.mjs';
import { BASE, DIST_DIR, distCandidates, rel, requireDist, urlForDistFile, walk } from './lib.mjs';

const ATTR = /<(a|img|link|script)\b[^>]*?\s(href|src)\s*=\s*(["'])(.*?)\3/gi;
const ID = /\sid\s*=\s*(["'])(.*?)\1/g;
const site = new URL(SITE_ORIGIN);

export function resolveUrl(href, pageUrl) {
	const url = new URL(href, site.origin + pageUrl);
	if (url.protocol !== site.protocol || url.host !== site.host) return null;
	return { path: url.pathname, hash: decodeURIComponent(url.hash.replace(/^#/, '')) };
}

function idsOf(file, cache) {
	if (!cache.has(file)) {
		const ids = new Set();
		const html = readFileSync(file, 'utf8');
		for (const m of html.matchAll(ID)) ids.add(m[2]);
		cache.set(file, ids);
	}
	return cache.get(file);
}

function targetFile(path) {
	for (const candidate of distCandidates(path)) {
		if (existsSync(candidate) && statSync(candidate).isFile()) return candidate;
	}
	return null;
}

function main() {
	requireDist();
	const pages = walk(DIST_DIR, new Set()).filter((f) => f.endsWith('.html'));
	const manifest = readManifest();
	const idCache = new Map();
	const problems = [];
	let checked = 0;
	for (const page of pages) {
		const html = readFileSync(page, 'utf8');
		const pageUrl = urlForDistFile(page);
		for (const m of html.matchAll(ATTR)) {
			const href = m[4].replace(/&amp;/g, '&');
			if (!href) continue;
			const resolved = resolveUrl(href, pageUrl);
			if (!resolved) continue;
			const { path, hash } = resolved;
			// Links to another version's root (the old-version banner) are served by a different build.
			if (isCrossVersionRoot(path, BASE, manifest)) continue;
			if (!path.startsWith(BASE)) {
				problems.push(`${rel(page)}: ${href} leaves the site base ${BASE}`);
				continue;
			}
			checked += 1;
			const target = path === pageUrl ? page : targetFile(path);
			if (!target) {
				problems.push(`${rel(page)}: ${href} -> ${path} does not exist`);
				continue;
			}
			if (hash && target.endsWith('.html') && !idsOf(target, idCache).has(hash)) {
				problems.push(`${rel(page)}: ${href} -> #${hash} is not an id on ${rel(target)}`);
			}
		}
	}
	if (problems.length) {
		console.error(`check-links: ${problems.length} problem(s) in ${pages.length} pages`);
		for (const p of problems) console.error(`  ${p}`);
		process.exit(1);
	}
	console.log(`check-links: ok (${checked} internal links and assets across ${pages.length} pages)`);
}

if (import.meta.url === `file://${process.argv[1]}`) main();
