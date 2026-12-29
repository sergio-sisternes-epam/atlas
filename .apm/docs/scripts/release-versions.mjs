#!/usr/bin/env node
// Chooses which releases the assembled Pages site serves.
//
//   node scripts/release-versions.mjs select --releases FILE --out FILE --main REF [--repo DIR] [--config FILE]
//
// --releases is the output of `gh api --paginate --slurp repos/OWNER/REPO/releases`
// (an array of pages, or one flat array). Published, non-draft, non-prerelease
// releases with a stable vX.Y.Z tag are grouped by minor; the highest patch of
// each minor that has a docs site (.apm/docs/astro.config.mjs) at its tag
// wins. Minors are taken newest first until `maxMinors` (from
// release-channels.json) are selected. The newest becomes /atlas/ (stable); the rest are historical.
// Every selected tag commit must be reachable from --main (the main branch
// ref); otherwise the run fails rather than publish an off-main release.
// A git error while checking a tag fails the run: an error is never "absent".
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { branchMinor, tagMinor } from '../src/lib/versioning.mjs';
import { SITE_DIR } from './lib.mjs';
import { need, parseArgs } from './docs-archive.mjs';
import { assertRealDir } from './real-dir.mjs';

export const CHANNELS_FILE = join(SITE_DIR, 'release-channels.json');
export const DOCS_MARKER = '.apm/docs/astro.config.mjs';
const SHA_RE = /^[0-9a-f]{40}$/;

/**
 * @typedef {{ tag_name: string, draft: boolean, prerelease: boolean }} Release
 * @typedef {{ tag: string, version: string }} Selected
 * @typedef {{ tag: string, reason: string }} Skipped
 */

/** Flatten `gh api --paginate --slurp` output. @param {unknown} json @returns {Release[]} */
export function flattenReleases(json) {
	if (!Array.isArray(json)) throw new Error('releases JSON must be an array');
	const flat = json.every(Array.isArray) ? json.flat() : json;
	for (const release of flat) {
		if (typeof release !== 'object' || release === null || typeof release.tag_name !== 'string') {
			throw new Error('every release needs a tag_name');
		}
		if (typeof release.draft !== 'boolean' || typeof release.prerelease !== 'boolean') {
			throw new Error(`release ${release.tag_name} lacks draft/prerelease flags`);
		}
	}
	return flat;
}

/** Numeric [major, minor, patch] of a stable tag. @param {string} tag */
function parts(tag) {
	return tag.slice(1).split('.').map(Number);
}

/** @param {number[]} a @param {number[]} b */
function compare(a, b) {
	for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
		const d = (a[i] ?? 0) - (b[i] ?? 0);
		if (d !== 0) return d;
	}
	return 0;
}

/**
 * Pick the releases to publish, newest minor first.
 * @param {Release[]} releases
 * @param {{ maxMinors: number, hasDocs: (tag: string) => boolean }} options
 * @returns {{ selected: Selected[], skipped: Skipped[] }}
 */
export function selectReleases(releases, { maxMinors, hasDocs }) {
	/** @type {Skipped[]} */
	const skipped = [];
	/** @type {Map<string, string[]>} */
	const byMinor = new Map();
	for (const release of releases) {
		const tag = release.tag_name;
		if (release.draft) skipped.push({ tag, reason: 'draft release' });
		else if (release.prerelease) skipped.push({ tag, reason: 'prerelease (not published as docs)' });
		else {
			const minor = tagMinor(tag);
			if (!minor) {
				skipped.push({ tag, reason: 'not a stable vX.Y.Z tag' });
				continue;
			}
			const tags = byMinor.get(minor) ?? [];
			if (!tags.includes(tag)) tags.push(tag);
			byMinor.set(minor, tags);
		}
	}
	const newestFirst = [...byMinor.entries()]
		.map(([version, tags]) => /** @type {[string, string[]]} */ ([version, tags.sort((a, b) => compare(parts(b), parts(a)))]))
		.sort((a, b) => compare(parts(b[1][0]), parts(a[1][0])));
	/** @type {Selected[]} */
	const selected = [];
	for (const [version, tags] of newestFirst) {
		if (selected.length >= maxMinors) {
			for (const tag of tags) skipped.push({ tag, reason: `beyond the retention cap of ${maxMinors} minors` });
			continue;
		}
		// Highest patch with a docs site wins; a patch without one does not hide an older eligible patch.
		let winner = null;
		for (const tag of tags) {
			if (winner) skipped.push({ tag, reason: `superseded by ${winner}` });
			else if (hasDocs(tag)) {
				winner = tag;
				selected.push({ tag, version });
			} else skipped.push({ tag, reason: `no ${DOCS_MARKER} at the tag` });
		}
	}
	return { selected, skipped };
}

/**
 * Read and validate release-channels.json.
 * @param {unknown} config
 * @returns {{ maxMinors: number, previewBranches: string[] }}
 */
export function checkChannelsConfig(config) {
	if (typeof config !== 'object' || config === null) throw new Error('release-channels.json must be an object');
	const { maxMinors, previewBranches } = /** @type {Record<string, unknown>} */ (config);
	if (!Number.isInteger(maxMinors) || /** @type {number} */ (maxMinors) < 1 || /** @type {number} */ (maxMinors) > 20) {
		throw new Error('maxMinors must be an integer from 1 to 20');
	}
	if (!Array.isArray(previewBranches)) throw new Error('previewBranches must be an array');
	const minors = new Set();
	for (const branch of previewBranches) {
		const minor = typeof branch === 'string' ? branchMinor(branch) : null;
		if (!minor) throw new Error(`preview branch ${JSON.stringify(branch)} must look like release/0.16 or release/0.16.0`);
		if (minors.has(minor)) throw new Error(`two preview branches for ${minor}`);
		minors.add(minor);
	}
	return { maxMinors: /** @type {number} */ (maxMinors), previewBranches: /** @type {string[]} */ (previewBranches) };
}

/** @param {string} file */
export function readChannelsConfig(file = CHANNELS_FILE) {
	return checkChannelsConfig(JSON.parse(readFileSync(file, 'utf8')));
}

/** Commit a local tag points at; throws when the tag is missing. @param {string} repo @param {string} tag */
export function tagCommit(repo, tag) {
	const commit = execFileSync('git', ['-C', repo, 'rev-parse', '--verify', '--quiet', `refs/tags/${tag}^{commit}`], {
		encoding: 'utf8',
	}).trim();
	if (!SHA_RE.test(commit)) throw new Error(`cannot resolve tag ${tag}`);
	return commit;
}

/** True when the tag tree has the docs site; throws on git errors. @param {string} repo @param {string} tag */
export function tagHasDocs(repo, tag) {
	const out = execFileSync('git', ['-C', repo, 'ls-tree', '--name-only', tagCommit(repo, tag), '--', DOCS_MARKER], {
		encoding: 'utf8',
	});
	return out.trim() === DOCS_MARKER;
}

/**
 * True when `commit` is reachable from `ref`, false when it is not; any other
 * git failure (unknown ref or commit) throws. @param {string} repo @param {string} commit @param {string} ref
 */
export function isAncestor(repo, commit, ref) {
	try {
		execFileSync('git', ['-C', repo, 'merge-base', '--is-ancestor', commit, ref], { stdio: ['ignore', 'ignore', 'pipe'] });
		return true;
	} catch (error) {
		if (/** @type {{ status?: number }} */ (error).status === 1) return false;
		throw new Error(`cannot check ${commit} against ${ref}: ${String(/** @type {any} */ (error).stderr ?? error).trim()}`);
	}
}

/**
 * Fail closed unless every selected release commit is reachable from main.
 * docs-release-asset.yml only publishes archives of tags on main; this keeps a
 * manually published release of an off-main tag from being deployed or backfilled.
 * @param {{ tag: string, commit: string }[]} selected
 * @param {(commit: string) => boolean} onMain
 * @param {string} mainRef shown in the error
 */
export function assertOnMain(selected, onMain, mainRef) {
	const off = selected.filter((s) => !onMain(s.commit));
	if (off.length) {
		throw new Error(
			`${off.map((s) => `${s.tag} (${s.commit})`).join(', ')} not reachable from ${mainRef}; ` +
				'refusing to publish docs of a release tagged off main (mark it a prerelease or retag it on main)',
		);
	}
}

function main() {
	const [command, ...rest] = process.argv.slice(2);
	if (command !== 'select') throw new Error('usage: release-versions.mjs select --releases FILE --out FILE --main REF');
	const args = parseArgs(rest);
	need(args, ['releases', 'out', 'main']);
	const repo = assertRealDir(args.repo ?? '.');
	const config = readChannelsConfig(args.config ?? CHANNELS_FILE);
	const releases = flattenReleases(JSON.parse(readFileSync(args.releases, 'utf8')));
	const { selected, skipped } = selectReleases(releases, {
		maxMinors: config.maxMinors,
		hasDocs: (tag) => tagHasDocs(repo, tag),
	});
	if (selected.length === 0) throw new Error('no published release has a docs site; nothing can serve /atlas/');
	const withCommits = selected.map((s) => ({ ...s, commit: tagCommit(repo, s.tag) }));
	assertOnMain(withCommits, (commit) => isAncestor(repo, commit, args.main), args.main);
	const plan = {
		stable: withCommits[0],
		historical: withCommits.slice(1),
		previews: config.previewBranches.map((branch) => ({ branch, version: branchMinor(branch) })),
		skipped,
	};
	writeFileSync(args.out, `${JSON.stringify(plan, null, 2)}\n`);
	for (const s of skipped) console.log(`::notice title=Docs version skipped::${s.tag}: ${s.reason}`);
	console.log(`release-versions: stable ${plan.stable.tag}; historical ${plan.historical.map((h) => h.tag).join(', ') || 'none'}`);
}

if (import.meta.url === `file://${process.argv[1]}`) {
	try {
		main();
	} catch (error) {
		console.error(`release-versions: ${/** @type {Error} */ (error).message}`);
		process.exit(1);
	}
}
