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
import { join, relative, resolve } from 'node:path';
import {
	LATEST_ALIAS,
	NEXT_PATH,
	SITE_ORIGIN,
	SITE_ROOT,
	VERSION_RE,
	branchMinor,
	previewPath,
	tagMinor,
	validateManifest,
	versionPath,
} from '../src/lib/versioning.mjs';
import { need, parseArgs, validateMetadata } from './docs-archive.mjs';
import { assertRealDir, realDirIfPresent } from './real-dir.mjs';

export { assertRealDir };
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
 * Every file under `dir` with its kind; never follows symlinks, including at
 * `dir` itself, which must be a real directory.
 * @param {string} dir
 * @returns {{ path: string, kind: 'file' | 'dir' | 'symlink' | 'other', size: number }[]}
 */
export function walkTree(dir) {
	return walk(assertRealDir(dir));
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
	const root = assertRealDir(from);
	if (!existsSync(join(root, 'index.html'))) throw new Error(`${from} has no index.html`);
	const bad = walk(root).filter((e) => e.kind === 'symlink' || e.kind === 'other');
	if (bad.length) throw new Error(`${from} contains symlinks or special files: ${bad.map((e) => e.path).join(', ')}`);
	if (realDirIfPresent(to) && readdirSync(to).length) throw new Error(`${to} is already populated`);
	cpSync(root, to, { recursive: true });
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
 *   next?: { ref: string } | null, previews?: { branch?: string, version: string }[] }} plan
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
			ref: p.branch ?? `release/${p.version.slice(1)}`,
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

/** @param {unknown} value @returns {value is Record<string, unknown>} */
function isObject(value) {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** @param {string} field @param {unknown} value @param {string} expected @returns {never} */
function invalidPlan(field, value, expected) {
	throw new Error(`invalid plan: ${field} must be ${expected}, got ${JSON.stringify(value)}`);
}

/** Validate all standalone --plan inputs before using any of them as paths. @param {unknown} plan */
function validatePlan(plan) {
	if (!isObject(plan)) invalidPlan('plan', plan, 'an object');
	if (!isObject(plan.stable)) invalidPlan('stable', plan.stable, 'an object');
	if (!Array.isArray(plan.historical)) invalidPlan('historical', plan.historical, 'an array');
	if (plan.previews !== undefined && !Array.isArray(plan.previews)) invalidPlan('previews', plan.previews, 'an array');

	const releases = [plan.stable, ...plan.historical];
	const tags = new Set();
	const versions = new Set();
	for (const [i, release] of releases.entries()) {
		const at = i === 0 ? 'stable' : `historical[${i - 1}]`;
		if (!isObject(release)) invalidPlan(at, release, 'an object');
		const { tag, version } = release;
		const minor = typeof tag === 'string' ? tagMinor(tag) : null;
		if (!minor) invalidPlan(`${at}.tag`, tag, 'a stable release tag (vX.Y.Z)');
		if (version !== minor) invalidPlan(`${at}.version`, version, `${minor} for tag ${tag}`);
		if (tags.has(tag)) invalidPlan(`${at}.tag`, tag, 'unique across releases');
		if (versions.has(version)) invalidPlan(`${at}.version`, version, 'unique across releases');
		tags.add(tag);
		versions.add(version);
	}

	const previews = plan.previews ?? [];
	const previewVersions = new Set();
	for (const [i, preview] of previews.entries()) {
		const at = `previews[${i}]`;
		if (!isObject(preview)) invalidPlan(at, preview, 'an object');
		const { version, branch } = preview;
		if (typeof version !== 'string' || !VERSION_RE.test(version)) invalidPlan(`${at}.version`, version, 'a minor version (vX.Y)');
		if (branch !== undefined && (typeof branch !== 'string' || branchMinor(branch) !== version)) {
			invalidPlan(`${at}.branch`, branch, `a release branch of ${version}`);
		}
		if (previewVersions.has(version)) invalidPlan(`${at}.version`, version, 'unique across previews');
		previewVersions.add(version);
	}
	return { releases, previews };
}

/**
 * Assemble the site. Throws on any problem; the caller must not deploy then.
 * @param {{ plan: any, releasesDir: string, out: string, nextDir?: string, nextRef?: string, previewsDir?: string }} input
 */
export function assemble({ plan, releasesDir, out, nextDir, nextRef, previewsDir }) {
	const { releases, previews } = validatePlan(plan);
	// Every input root must be a real directory before anything is read, copied or rewritten.
	releasesDir = assertRealDir(releasesDir);
	for (const release of releases) {
		const dir = assertRealDir(join(releasesDir, release.tag));
		assertRealDir(join(dir, 'root'));
		assertRealDir(join(dir, 'snapshot'));
	}
	if (nextDir) nextDir = assertRealDir(nextDir);
	if (previewsDir && previews.length) {
		previewsDir = assertRealDir(previewsDir);
		for (const preview of previews) assertRealDir(join(previewsDir, preview.version));
	}
	const existing = realDirIfPresent(out);
	if (existing && readdirSync(existing).length) throw new Error(`${out} must be empty`);
	out = existing ?? resolve(out);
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
