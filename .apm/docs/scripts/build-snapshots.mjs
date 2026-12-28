#!/usr/bin/env node
// Builds every older version listed in public/versions.json from its release
// tag and copies it into dist/<version>/, next to the latest build in dist/.
// Run after `npm run build`. The Markdown for old versions is never stored on
// main: each snapshot is rebuilt from the tag's own .apm/docs sources.
import { cpSync, existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { SITE_ROOT } from '../src/lib/versioning.mjs';
import { BASE, DIST_DIR, SITE_DIR, requireDist } from './lib.mjs';
import { checkManifest, readManifest } from './versions.mjs';

function run(cmd, args, options = {}) {
	execFileSync(cmd, args, { stdio: 'inherit', ...options });
}

function main() {
	if (BASE !== SITE_ROOT) {
		console.error(`build-snapshots: run from the latest build (DOCS_BASE=${SITE_ROOT}), not ${BASE}`);
		process.exit(1);
	}
	requireDist();
	const manifest = readManifest();
	const problems = checkManifest(manifest);
	if (problems.length) {
		for (const p of problems) console.error(`build-snapshots: ${p}`);
		process.exit(1);
	}
	const snapshots = manifest.filter((entry) => !entry.latest);
	if (snapshots.length === 0) {
		console.log('build-snapshots: no older versions listed; latest only');
		return;
	}
	const repoRoot = execFileSync('git', ['rev-parse', '--show-toplevel'], { cwd: SITE_DIR, encoding: 'utf8' }).trim();
	for (const entry of snapshots) {
		const worktree = mkdtempSync(join(tmpdir(), `atlas-docs-${entry.version}-`));
		try {
			// validateManifest only admits refs shaped like v1.2.3, and execFile never uses a shell.
			run('git', ['-C', repoRoot, 'worktree', 'add', '--detach', worktree, `refs/tags/${entry.ref}`]);
			const siteDir = join(worktree, '.apm', 'docs');
			if (!existsSync(join(siteDir, 'astro.config.mjs'))) {
				throw new Error(`${entry.ref} has no .apm/docs site to build`);
			}
			const env = { ...process.env, DOCS_BASE: entry.path, DOCS_VERSION: entry.version, DOCS_IS_LATEST: 'false' };
			run('npm', ['ci'], { cwd: siteDir, env });
			run('npm', ['run', 'build'], { cwd: siteDir, env });
			const target = join(DIST_DIR, entry.path.slice(SITE_ROOT.length));
			rmSync(target, { recursive: true, force: true });
			cpSync(join(siteDir, 'dist'), target, { recursive: true });
			console.log(`build-snapshots: ${entry.version} (${entry.ref}) -> ${entry.path}`);
		} finally {
			try {
				execFileSync('git', ['-C', repoRoot, 'worktree', 'remove', '--force', worktree], { stdio: 'ignore' });
			} catch {
				rmSync(worktree, { recursive: true, force: true });
			}
		}
	}
}

main();
