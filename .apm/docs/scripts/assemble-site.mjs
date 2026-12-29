#!/usr/bin/env node
// Assembles the multi-version Pages site from verified per-version builds,
// then validates it. Never rebuilds or reindexes anything: every version keeps
// the Pagefind index it was built with.
//
//   node scripts/assemble-site.mjs --plan FILE --releases DIR --out DIR
//        [--next DIR --next-ref SHA] [--previews DIR]
//
// --plan     output of `release-versions.mjs select`
// --releases directory holding one extracted archive per tag (<tag>/root, <tag>/snapshot, <tag>/metadata.json)
// --next     dist/ of main built with DOCS_CHANNEL=next
// --previews directory holding one dist per preview minor (<vX.Y>/)
//
// Layout of --out (uploaded as the Pages artifact; Pages adds /atlas/):
//   ./            newest release root/  (stable)
//   vX.Y/         snapshot/ of every selected release, including the newest
//   next/         main
//   preview/vX.Y/ allowlisted release branches
//   latest/       redirect to /atlas/
//   versions.json generated last
import { cpSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import {
	LATEST_ALIAS,
	NEXT_PATH,
	SITE_ORIGIN,
	SITE_ROOT,
	previewPath,
	validateManifest,
	versionPath,
} from '../src/lib/versioning.mjs';
import { need, parseArgs, validateMetadata } from './docs-archive.mjs';

export const MAX_SITE_BYTES = 1024 * 1024 * 1024;
const RESERVED = /^(next|latest|preview|versions\.json|v\d+\.\d+)$/;
// A complete start tag (quoted values may contain ">"), so attributes that
// follow href/src, such as rel="canonical", are part of the match.
const URL_TAG = /<(?:a|img|link|script|source|iframe)\b(?:[^>"']|"[^"]*"|'[^']*')*>/gi;
const URL_ATTR = /\s(?:href|src)\s*=\s*(["'])(.*?)\1/i;
const CSS_URL = /url\(\s*(["']?)([^)"']+)\1\s*\)/gi;
const CANONICAL = /\srel\s*=\s*(["'])canonical\1/i;
// Starlight gives 404 pages a canonical URL (/404/) that Pages never serves.
const isNotFound = (/** @type {string} */ rel) => rel === '404.html' || rel.endsWith('/404.html');

/**
 * The same-origin candidates of an HTML page: the first href or src of every
 * linking tag. A 404 page's canonical link is skipped wherever rel appears.
 * @param {string} html @param {string} rel site-relative path of the page
 */
export function htmlRefs(html, rel) {
	const refs = [];
	for (const [tag] of html.matchAll(URL_TAG)) {
		const m = URL_ATTR.exec(tag);
		if (!m) continue;
		if (isNotFound(rel) && CANONICAL.test(tag)) continue;
		refs.push(m[2]);
	}
	return refs;
}

/**
 * Throw unless `dir` is itself a directory. Uses lstat, so a symlink to a
 * directory is refused instead of followed: copying it would copy the link,
 * and later rewrites would then mutate the link's target. @param {string} dir
 */
export function assertRealDir(dir) {
	let stat;
	try {
		stat = lstatSync(dir);
	} catch (error) {
		if (/** @type {NodeJS.ErrnoException} */ (error).code === 'ENOENT') throw new Error(`${dir} does not exist`);
		throw error;
	}
	if (stat.isSymbolicLink()) throw new Error(`${dir} is a symlink; inputs must be real directories`);
	if (!stat.isDirectory()) throw new Error(`${dir} is not a directory`);
}

/**
 * Every file under `dir` with its kind; never follows symlinks, including at
 * `dir` itself, which must be a real directory.
 * @param {string} dir
 * @returns {{ path: string, kind: 'file' | 'dir' | 'symlink' | 'other', size: number }[]}
 */
export function walkTree(dir) {
	assertRealDir(dir);
	return walk(dir);
}

/** @param {string} dir @returns {{ path: string, kind: 'file' | 'dir' | 'symlink' | 'other', size: number }[]} */
function walk(dir) {
	const out = [];
	for (const name of readdirSync(dir).sort()) {
		const full = join(dir, name);
		const stat = lstatSync(full);
		if (stat.isSymbolicLink()) out.push({ path: full, kind: 'symlink', size: 0 });
		else if (stat.isDirectory()) out.push({ path: full, kind: 'dir', size: 0 }, ...walk(full));
		else if (stat.isFile()) out.push({ path: full, kind: 'file', size: stat.size });
		else out.push({ path: full, kind: 'other', size: 0 });
	}
	return /** @type {any} */ (out);
}

/**
 * Copy a build into the site, refusing a symlinked root, symlinks and special
 * files. The build's own versions.json (a build-time fallback) is dropped:
 * only the generated /atlas/versions.json is published. @param {string} from @param {string} to
 */
function copyBuild(from, to) {
	assertRealDir(from);
	if (!existsSync(join(from, 'index.html'))) throw new Error(`${from} has no index.html`);
	const bad = walkTree(from).filter((e) => e.kind === 'symlink' || e.kind === 'other');
	if (bad.length) throw new Error(`${from} contains symlinks or special files: ${bad.map((e) => e.path).join(', ')}`);
	if (existsSync(to) && readdirSync(to).length) throw new Error(`${to} is already populated`);
	cpSync(from, to, { recursive: true });
	rmSync(join(to, 'versions.json'), { force: true });
}

/** Site-relative path ("concepts/jdex/index.html") -> URL path ("/atlas/concepts/jdex/"). @param {string} rel */
function urlOf(rel) {
	if (rel === 'index.html') return SITE_ROOT;
	if (rel.endsWith('/index.html')) return SITE_ROOT + rel.slice(0, -'index.html'.length);
	return SITE_ROOT + rel;
}

/** @param {string} html @param {(attrs: string) => string | null} replace */
function mapTags(html, tagName, replace) {
	return html.replace(new RegExp(`<${tagName}\\b[^>]*>`, 'gi'), (tag) => replace(tag) ?? tag);
}

/**
 * Point canonical links of a historical build at the equivalent stable page
 * when the stable build has it. @param {string} html @param {string} base @param {Set<string>} stablePages
 */
export function rewriteCanonical(html, base, stablePages) {
	return mapTags(html, 'link', (tag) => {
		if (!/\srel\s*=\s*(["'])canonical\1/i.test(tag)) return null;
		const m = /\shref\s*=\s*(["'])(.*?)\1/i.exec(tag);
		if (!m) return null;
		const prefix = SITE_ORIGIN + base;
		if (!m[2].startsWith(prefix)) return null;
		const inner = m[2].slice(prefix.length).split(/[?#]/)[0];
		const rel = inner === '' ? 'index.html' : inner.endsWith('/') ? `${inner}index.html` : inner;
		if (!stablePages.has(rel)) return null;
		return tag.replace(m[0], ` href=${m[1]}${SITE_ORIGIN}${SITE_ROOT}${inner}${m[1]}`);
	});
}

/** Ensure an unreleased build carries noindex. @param {string} html */
export function ensureNoindex(html) {
	if (/<meta\b[^>]*name\s*=\s*(["'])robots\1[^>]*noindex/i.test(html)) return html;
	return html.replace(/<head(\s[^>]*)?>/i, (head) => `${head}<meta name="robots" content="noindex, follow">`);
}

/** @param {string} dir @param {(html: string) => string} fn */
function rewriteHtml(dir, fn) {
	for (const entry of walkTree(dir)) {
		if (entry.kind !== 'file' || !entry.path.endsWith('.html')) continue;
		const html = readFileSync(entry.path, 'utf8');
		const next = fn(html);
		if (next !== html) writeFileSync(entry.path, next);
	}
}

export function redirectPage(target) {
	const url = SITE_ORIGIN + target;
	return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Redirecting to the latest Atlas documentation</title>
<meta name="robots" content="noindex">
<link rel="canonical" href="${url}">
<meta http-equiv="refresh" content="0; url=${target}">
</head>
<body>
<p>The latest Atlas documentation lives at <a href="${target}">${url}</a>.</p>
</body>
</html>
`;
}

const NOT_FOUND = `<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Page not found | Atlas</title><meta name="robots" content="noindex"></head>
<body><h1>Page not found</h1><p><a href="${SITE_ROOT}">Go to the Atlas documentation</a>.</p></body>
</html>
`;

/**
 * Build the manifest for the assembled site.
 * @param {{ stable: { tag: string, version: string }, historical: { tag: string, version: string }[],
 *   next?: { ref: string } | null, previews?: { branch: string, version: string }[] }} plan
 */
export function buildManifest(plan) {
	return [
		{
			label: `${plan.stable.version} (latest)`,
			version: plan.stable.version,
			path: SITE_ROOT,
			latest: true,
			channel: 'stable',
			ref: plan.stable.tag,
			aliases: [LATEST_ALIAS, versionPath(plan.stable.version)],
		},
		...(plan.next ? [{ label: 'next (unreleased)', version: 'next', path: NEXT_PATH, latest: false, channel: 'next', ref: plan.next.ref }] : []),
		...(plan.previews ?? []).map((p) => ({
			label: `${p.version} (preview)`,
			version: `${p.version}-preview`,
			path: previewPath(p.version),
			latest: false,
			channel: 'preview',
			ref: p.branch,
		})),
		...plan.historical.map((h) => ({
			label: h.version,
			version: h.version,
			path: versionPath(h.version),
			latest: false,
			channel: 'historical',
			ref: h.tag,
		})),
	];
}

/**
 * Assemble the site. Throws on any problem; the caller must not deploy then.
 * @param {{ plan: any, releasesDir: string, out: string, nextDir?: string, nextRef?: string, previewsDir?: string }} input
 */
export function assemble({ plan, releasesDir, out, nextDir, nextRef, previewsDir }) {
	const releases = [plan.stable, ...plan.historical];
	const previews = plan.previews ?? [];
	// Every input root must be a real directory before anything is read, copied or rewritten.
	const inputs = [
		releasesDir,
		...releases.flatMap((r) => [join(releasesDir, r.tag), join(releasesDir, r.tag, 'root'), join(releasesDir, r.tag, 'snapshot')]),
		...(nextDir ? [nextDir] : []),
		...(previewsDir && previews.length ? [previewsDir, ...previews.map((p) => join(previewsDir, p.version))] : []),
	];
	for (const dir of inputs) assertRealDir(dir);
	if (existsSync(out) && readdirSync(out).length) throw new Error(`${out} must be empty`);
	mkdirSync(out, { recursive: true });
	for (const release of releases) {
		const dir = join(releasesDir, release.tag);
		const metadata = JSON.parse(readFileSync(join(dir, 'metadata.json'), 'utf8'));
		const problems = validateMetadata(metadata, { tag: release.tag, ...(release.commit ? { commit: release.commit } : {}) });
		if (problems.length) throw new Error(`${release.tag}: ${problems.join('; ')}`);
	}

	const stableRoot = join(releasesDir, plan.stable.tag, 'root');
	const reserved = readdirSync(stableRoot).filter((name) => RESERVED.test(name) && name !== 'versions.json');
	if (reserved.length) throw new Error(`stable build uses reserved top-level names: ${reserved.join(', ')}`);
	copyBuild(stableRoot, out);
	const stablePages = new Set(
		walkTree(out)
			.filter((e) => e.kind === 'file' && e.path.endsWith('.html'))
			.map((e) => relative(out, e.path).split('\\').join('/')),
	);

	for (const release of releases) {
		const target = join(out, release.version);
		copyBuild(join(releasesDir, release.tag, 'snapshot'), target);
		rewriteHtml(target, (html) => rewriteCanonical(html, versionPath(release.version), stablePages));
	}
	const next = nextDir ? { ref: nextRef ?? 'main' } : null;
	if (nextDir) {
		copyBuild(nextDir, join(out, 'next'));
		rewriteHtml(join(out, 'next'), ensureNoindex);
	}
	for (const p of previews) {
		if (!previewsDir) throw new Error('--previews is required when the plan lists previews');
		const target = join(out, 'preview', p.version);
		mkdirSync(join(out, 'preview'), { recursive: true });
		copyBuild(join(previewsDir, p.version), target);
		rewriteHtml(target, ensureNoindex);
	}

	mkdirSync(join(out, 'latest'), { recursive: true });
	writeFileSync(join(out, 'latest', 'index.html'), redirectPage(SITE_ROOT));
	if (!existsSync(join(out, '404.html'))) writeFileSync(join(out, '404.html'), NOT_FOUND);

	const manifest = buildManifest({ ...plan, next, previews });
	writeFileSync(join(out, 'versions.json'), `${JSON.stringify(manifest, null, '\t')}\n`);
	const problems = validateSite(out);
	if (problems.length) throw new Error(`assembled site is invalid:\n  ${problems.join('\n  ')}`);
	return manifest;
}

/**
 * Validate an assembled tree: manifest, version roots and aliases, Pagefind
 * per version, internal links and CSS urls, no symlinks or special files, size.
 * @param {string} out
 * @param {{ maxBytes?: number }} [options]
 * @returns {string[]}
 */
export function validateSite(out, { maxBytes = MAX_SITE_BYTES } = {}) {
	const problems = [];
	const entries = walkTree(out);
	const files = new Set();
	let total = 0;
	for (const entry of entries) {
		const rel = relative(out, entry.path).split('\\').join('/');
		if (entry.kind === 'symlink' || entry.kind === 'other') problems.push(`${rel}: not a regular file or directory`);
		if (entry.kind === 'file') {
			files.add(rel);
			total += entry.size;
		}
	}
	if (total > maxBytes) problems.push(`site is ${total} bytes; GitHub Pages allows ${maxBytes}`);

	let manifest;
	try {
		manifest = JSON.parse(readFileSync(join(out, 'versions.json'), 'utf8'));
	} catch {
		return [...problems, 'versions.json is missing or invalid JSON'];
	}
	problems.push(...validateManifest(manifest, { assembled: true }).map((p) => `versions.json: ${p}`));
	const relOf = (/** @type {string} */ path) => path.slice(SITE_ROOT.length);
	for (const entry of Array.isArray(manifest) ? manifest : []) {
		const aliases = Array.isArray(entry.aliases) ? entry.aliases : [];
		for (const path of [entry.path, ...aliases]) {
			if (typeof path !== 'string' || !files.has(`${relOf(path)}index.html`)) problems.push(`versions.json: ${path} has no index.html`);
		}
		// A per-minor alias (/atlas/vX.Y/) is a full build that needs its own index; /atlas/latest/ is only a redirect.
		for (const path of [entry.path, ...aliases.filter((alias) => alias !== LATEST_ALIAS)]) {
			if (typeof path === 'string' && !files.has(`${relOf(path)}pagefind/pagefind.js`)) {
				problems.push(`${path}: missing its own Pagefind index (pagefind/pagefind.js)`);
			}
		}
	}

	const exists = (/** @type {string} */ urlPath) => {
		if (!urlPath.startsWith(SITE_ROOT)) return false;
		let inner;
		try {
			inner = decodeURIComponent(urlPath.slice(SITE_ROOT.length));
		} catch {
			return false;
		}
		if (inner === '' || inner.endsWith('/')) return files.has(`${inner}index.html`);
		return files.has(inner) || files.has(`${inner}/index.html`) || files.has(`${inner}.html`);
	};
	const origin = new URL(SITE_ORIGIN);
	let checked = 0;
	for (const rel of files) {
		const isHtml = rel.endsWith('.html');
		if (!isHtml && !rel.endsWith('.css')) continue;
		const text = readFileSync(join(out, rel), 'utf8');
		const pageUrl = origin.origin + urlOf(rel);
		const refs = isHtml ? htmlRefs(text, rel) : [...text.matchAll(CSS_URL)].map((m) => m[2]);
		for (const raw of refs) {
			const href = raw.replace(/&amp;/g, '&').trim();
			if (!href || href.startsWith('data:')) continue;
			let url;
			try {
				url = new URL(href, pageUrl);
			} catch {
				continue;
			}
			if (url.protocol !== origin.protocol || url.host !== origin.host) continue;
			checked += 1;
			if (!url.pathname.startsWith(SITE_ROOT)) problems.push(`${rel}: ${href} leaves ${SITE_ROOT}`);
			else if (!exists(url.pathname)) problems.push(`${rel}: ${href} -> ${url.pathname} does not exist`);
		}
	}
	if (checked === 0) problems.push('no internal links found; the site looks empty');
	return problems;
}

function main() {
	const args = parseArgs(process.argv.slice(2));
	need(args, ['plan', 'releases', 'out']);
	const plan = JSON.parse(readFileSync(args.plan, 'utf8'));
	const manifest = assemble({
		plan,
		releasesDir: args.releases,
		out: args.out,
		nextDir: args.next,
		nextRef: args['next-ref'],
		previewsDir: args.previews,
	});
	for (const entry of manifest) console.log(`assemble-site: ${entry.path} <- ${entry.ref} (${entry.channel})`);
	console.log(`assemble-site: ok (${manifest.length} versions in ${args.out})`);
}

if (import.meta.url === `file://${process.argv[1]}`) {
	try {
		main();
	} catch (error) {
		console.error(`assemble-site: ${/** @type {Error} */ (error).message}`);
		process.exit(1);
	}
}
