#!/usr/bin/env node
// Builds documentation for a git ref in a temporary worktree, using that ref's
// own .apm/docs sources, lockfile and build scripts.
//
//   node scripts/build-docs-ref.mjs archive --tag vX.Y.Z --out DIR
//       Two renders of a release tag (root/ at /atlas/, snapshot/ at /atlas/vX.Y/),
//       packed by scripts/docs-archive.mjs into DIR/docs-site.tar.gz(.sha256).
//       Exits 3 (with a notice) when the tag has no .apm/docs site.
//   node scripts/build-docs-ref.mjs preview --branch release/X.Y[.Z] --out DIR
//       One render of origin/<branch> at /atlas/preview/vX.Y/ into DIR.
//
// Content, config and the Astro toolchain come from the ref; only packing and
// verification use this checkout's scripts. Release tags built before the
// channel variables existed understand DOCS_IS_LATEST, so both are passed.
// The ref's .apm/, .apm/docs/ and dist/ must be real directories: a symlink
// would build, copy or pack files from outside the checked-out ref.
import { execFileSync } from 'node:child_process';
import { cpSync, existsSync, lstatSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { SITE_ROOT, branchMinor, previewPath, tagMinor, versionPath } from '../src/lib/versioning.mjs';
import { SITE_DIR } from './lib.mjs';
import { ARCHIVE_NAME, CHECKSUM_NAME, assertRealDir, need, parseArgs } from './docs-archive.mjs';
import { tagCommit } from './release-versions.mjs';

const NO_DOCS_EXIT = 3;

function run(cmd, args, options = {}) {
	execFileSync(cmd, args, { stdio: 'inherit', ...options });
}

function git(repo, args) {
	return execFileSync('git', ['-C', repo, ...args], { encoding: 'utf8' }).trim();
}

/**
 * The docs site directory of a checked-out ref, or null when the ref has none.
 * `.apm` and `.apm/docs` are checked with lstat and must be real directories.
 * @param {string} worktree
 */
export function siteDirOf(worktree) {
	const apm = join(worktree, '.apm');
	const site = join(apm, 'docs');
	for (const dir of [apm, site]) {
		try {
			lstatSync(dir);
		} catch (error) {
			if (/** @type {NodeJS.ErrnoException} */ (error).code === 'ENOENT') return null;
			throw error;
		}
		assertRealDir(dir);
	}
	return site;
}

/** Check out `ref` into a temporary worktree, run `fn(siteDir | null)`, always clean up. */
function withWorktree(repo, ref, label, fn) {
	const worktree = mkdtempSync(join(tmpdir(), `atlas-docs-${label}-`));
	try {
		run('git', ['-C', repo, 'worktree', 'add', '--detach', worktree, ref]);
		return fn(siteDirOf(worktree));
	} finally {
		try {
			execFileSync('git', ['-C', repo, 'worktree', 'remove', '--force', worktree], { stdio: 'ignore' });
		} catch {
			rmSync(worktree, { recursive: true, force: true });
		}
	}
}

/**
 * Replace `target` with a copy of the site's dist/. cpSync would copy a
 * symlinked dist/ as a link that packing then follows, so dist/ must be a real
 * directory. @param {string} siteDir @param {string} target
 */
export function copyDist(siteDir, target) {
	const dist = join(siteDir, 'dist');
	assertRealDir(dist);
	rmSync(target, { recursive: true, force: true });
	cpSync(dist, target, { recursive: true });
}

/** npm ci once, then one `npm run build` per render, copying dist/ out each time. */
function render(siteDir, renders) {
	const base = { ...process.env, ASTRO_TELEMETRY_DISABLED: '1', DOCS_DRAFT_RELEASE: '' };
	run('npm', ['ci', '--no-audit', '--no-fund'], { cwd: siteDir, env: base });
	for (const { env, target } of renders) {
		rmSync(join(siteDir, 'dist'), { recursive: true, force: true });
		run('npm', ['run', 'build'], { cwd: siteDir, env: { ...base, ...env } });
		copyDist(siteDir, target);
	}
}

function archive(repo, args) {
	need(args, ['tag', 'out']);
	const { tag } = args;
	const version = tagMinor(tag);
	if (!version) throw new Error(`${tag} is not a stable release tag (vX.Y.Z)`);
	const commit = tagCommit(repo, tag);
	const tooling = git(repo, ['rev-parse', 'HEAD']);
	const stage = mkdtempSync(join(tmpdir(), `atlas-docs-stage-${version}-`));
	try {
		const built = withWorktree(repo, commit, version, (siteDir) => {
			if (!siteDir || !existsSync(join(siteDir, 'astro.config.mjs'))) return false;
			render(siteDir, [
				{
					env: { DOCS_BASE: SITE_ROOT, DOCS_VERSION: version, DOCS_IS_LATEST: 'true', DOCS_CHANNEL: 'stable' },
					target: join(stage, 'root'),
				},
				{
					env: { DOCS_BASE: versionPath(version), DOCS_VERSION: version, DOCS_IS_LATEST: 'false', DOCS_CHANNEL: 'historical' },
					target: join(stage, 'snapshot'),
				},
			]);
			return true;
		});
		if (!built) {
			console.log(`::notice title=No docs site at ${tag}::${tag} has no .apm/docs/astro.config.mjs; nothing to package.`);
			process.exitCode = NO_DOCS_EXIT;
			return;
		}
		run(process.execPath, [
			join(SITE_DIR, 'scripts', 'docs-archive.mjs'), 'pack',
			'--root', join(stage, 'root'), '--snapshot', join(stage, 'snapshot'),
			'--tag', tag, '--commit', commit, '--out', args.out, '--tooling-commit', tooling,
		]);
		run(process.execPath, [
			join(SITE_DIR, 'scripts', 'docs-archive.mjs'), 'verify', '--dir', args.out, '--tag', tag, '--commit', commit,
		]);
		console.log(`build-docs-ref: ${tag} (${commit}) -> ${join(args.out, ARCHIVE_NAME)} + ${CHECKSUM_NAME}`);
	} finally {
		rmSync(stage, { recursive: true, force: true });
	}
}

function preview(repo, args) {
	need(args, ['branch', 'out']);
	const version = branchMinor(args.branch);
	if (!version) throw new Error(`${args.branch} is not a release branch (release/X.Y or release/X.Y.Z)`);
	const commit = git(repo, ['rev-parse', '--verify', `refs/remotes/origin/${args.branch}^{commit}`]);
	withWorktree(repo, commit, `preview-${version}`, (siteDir) => {
		if (!siteDir || !existsSync(join(siteDir, 'astro.config.mjs'))) throw new Error(`${args.branch} has no .apm/docs site`);
		render(siteDir, [
			{
				env: { DOCS_BASE: previewPath(version), DOCS_VERSION: version, DOCS_IS_LATEST: 'false', DOCS_CHANNEL: 'preview' },
				target: args.out,
			},
		]);
	});
	console.log(`build-docs-ref: ${args.branch} (${commit}) -> ${args.out}`);
}

function main() {
	const [command, ...rest] = process.argv.slice(2);
	const args = parseArgs(rest);
	const repo = git(SITE_DIR, ['rev-parse', '--show-toplevel']);
	if (command === 'archive') archive(repo, args);
	else if (command === 'preview') preview(repo, args);
	else throw new Error('usage: build-docs-ref.mjs archive --tag vX.Y.Z --out DIR | preview --branch release/X.Y --out DIR');
}

if (import.meta.url === `file://${process.argv[1]}`) {
	try {
		main();
	} catch (error) {
		console.error(`build-docs-ref: ${/** @type {Error} */ (error).message}`);
		process.exit(1);
	}
}
