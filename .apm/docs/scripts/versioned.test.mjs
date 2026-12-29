import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import {
	copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, symlinkSync, truncateSync, writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
import { test } from 'node:test';
import {
	ARCHIVE_NAME,
	CHECKSUM_NAME,
	LIMITS,
	checksumLine,
	extractArchive,
	loadArchiveDir,
	packArchive,
	parseChecksum,
	readArchive,
	tarBuffer,
	verifyArchive,
} from './docs-archive.mjs';
import { checkChannelsConfig, flattenReleases, selectReleases } from './release-versions.mjs';
import { publishReleaseAsset } from './publish-release-asset.mjs';
import { assemble, ensureNoindex, htmlRefs, rewriteCanonical, validateSite } from './assemble-site.mjs';
import { copyDist, siteDirOf } from './build-docs-ref.mjs';
import { SITE_ORIGIN, resolveDocsEnv, resolveDraftRelease, validateManifest } from '../src/lib/versioning.mjs';
import { createVersionSwitch } from '../src/lib/version-switch.mjs';

const COMMIT = 'a'.repeat(40);
const OTHER = 'b'.repeat(40);
const ARCHIVE_SCRIPT = fileURLToPath(new URL('./docs-archive.mjs', import.meta.url));
const SELECT_SCRIPT = fileURLToPath(new URL('./release-versions.mjs', import.meta.url));

function tempDir(t, label) {
	const dir = mkdtempSync(join(tmpdir(), `atlas-docs-${label}-`));
	t.after(() => rmSync(dir, { recursive: true, force: true }));
	return dir;
}

/** A tiny build: index, one page linking home, favicon, Pagefind stub. */
function makeBuild(dir, base, { canonical = true, extra = '' } = {}) {
	mkdirSync(join(dir, 'guide'), { recursive: true });
	mkdirSync(join(dir, 'pagefind'), { recursive: true });
	const head = (path) => (canonical ? `<link rel="canonical" href="${SITE_ORIGIN}${base}${path}"/>` : '');
	writeFileSync(join(dir, 'index.html'), `<html><head>${head('')}<link rel="icon" href="${base}favicon.svg"></head><body><a href="${base}guide/">Guide</a>${extra}</body></html>`);
	writeFileSync(join(dir, 'guide', 'index.html'), `<html><head>${head('guide/')}</head><body><a href="../">Home</a></body></html>`);
	writeFileSync(join(dir, 'favicon.svg'), '<svg/>');
	writeFileSync(join(dir, 'pagefind', 'pagefind.js'), '');
	writeFileSync(join(dir, 'versions.json'), '[]');
	return dir;
}

function metadata(tag, commit = COMMIT) {
	const version = tag.replace(/\.\d+$/, '');
	return { format: 1, tag, commit, version, bases: { root: '/atlas/', snapshot: `/atlas/${version}/` } };
}

function makeArchive(t, tag = 'v0.15.0') {
	const dir = tempDir(t, 'archive');
	const version = tag.replace(/\.\d+$/, '');
	makeBuild(join(dir, 'root'), '/atlas/');
	makeBuild(join(dir, 'snapshot'), `/atlas/${version}/`);
	return packArchive({ rootDir: join(dir, 'root'), snapshotDir: join(dir, 'snapshot'), metadata: metadata(tag) });
}

/** Assembler inputs: releases v0.16.1 (stable) and v0.15.0, next, and a v0.17 preview. */
function makeSiteInputs(work) {
	const releases = join(work, 'releases');
	for (const [tag, version] of [['v0.16.1', 'v0.16'], ['v0.15.0', 'v0.15']]) {
		makeBuild(join(releases, tag, 'root'), '/atlas/');
		makeBuild(join(releases, tag, 'snapshot'), `/atlas/${version}/`, { extra: version === 'v0.15' ? '<a href="/atlas/v0.15/only-old/">Old</a>' : '' });
		writeFileSync(join(releases, tag, 'metadata.json'), JSON.stringify(metadata(tag)));
	}
	mkdirSync(join(releases, 'v0.15.0', 'snapshot', 'only-old'));
	writeFileSync(join(releases, 'v0.15.0', 'snapshot', 'only-old', 'index.html'), `<html><head><link rel="canonical" href="${SITE_ORIGIN}/atlas/v0.15/only-old/"></head></html>`);
	const next = makeBuild(join(work, 'next'), '/atlas/next/');
	const previews = join(work, 'previews');
	makeBuild(join(previews, 'v0.17'), '/atlas/preview/v0.17/');
	const plan = {
		stable: { tag: 'v0.16.1', version: 'v0.16', commit: COMMIT },
		historical: [{ tag: 'v0.15.0', version: 'v0.15', commit: COMMIT }],
		previews: [{ branch: 'release/0.17.0', version: 'v0.17' }],
	};
	return { plan, releases, next, previews };
}

const META = { path: 'metadata.json', data: Buffer.from(JSON.stringify(metadata('v0.15.0'))) };
const INDEXES = [
	{ path: 'root/index.html', data: Buffer.from('<html></html>') },
	{ path: 'snapshot/index.html', data: Buffer.from('<html></html>') },
];
const hostile = (...entries) => gzipSync(tarBuffer([META, ...INDEXES, ...entries]));

test('docs env channels map to fixed bases and reject contradictions', () => {
	assert.deepEqual(resolveDocsEnv({ DOCS_CHANNEL: 'next' }), {
		base: '/atlas/next/', version: 'v0.15', isLatest: false, channel: 'next', key: 'next', siteRoot: '/atlas/',
	});
	assert.equal(resolveDocsEnv({ DOCS_CHANNEL: 'preview', DOCS_VERSION: 'v0.16' }).base, '/atlas/preview/v0.16/');
	assert.equal(resolveDocsEnv({ DOCS_CHANNEL: 'preview', DOCS_VERSION: 'v0.16' }).key, 'v0.16-preview');
	// Release tags built before channels existed pass DOCS_IS_LATEST only.
	assert.equal(resolveDocsEnv({ DOCS_BASE: '/atlas/v0.14/', DOCS_VERSION: 'v0.14', DOCS_IS_LATEST: 'false' }).channel, 'historical');
	assert.throws(() => resolveDocsEnv({ DOCS_CHANNEL: 'next', DOCS_IS_LATEST: 'true' }), /contradicts/);
	assert.throws(() => resolveDocsEnv({ DOCS_CHANNEL: 'next', DOCS_BASE: '/atlas/' }), /DOCS_BASE must be \/atlas\/next\//);
	assert.throws(() => resolveDocsEnv({ DOCS_CHANNEL: 'beta' }), /DOCS_CHANNEL/);
	assert.equal(resolveDraftRelease({ DOCS_CHANNEL: 'next', DOCS_DRAFT_RELEASE: 'v0.15.1' }), 'v0.15.1');
	assert.equal(resolveDraftRelease({ DOCS_CHANNEL: 'preview', DOCS_VERSION: 'v0.15', DOCS_DRAFT_RELEASE: 'v0.15.1' }), null);
});

test('assembled manifest requires channels and refs and keeps keys and paths unique', () => {
	const stable = { label: 'v0.16 (latest)', version: 'v0.16', path: '/atlas/', latest: true, channel: 'stable', ref: 'v0.16.1', aliases: ['/atlas/latest/', '/atlas/v0.16/'] };
	const next = { label: 'next', version: 'next', path: '/atlas/next/', latest: false, channel: 'next', ref: COMMIT };
	const preview = { label: 'v0.17 (preview)', version: 'v0.17-preview', path: '/atlas/preview/v0.17/', latest: false, channel: 'preview', ref: 'release/0.17.0' };
	const old = { label: 'v0.15', version: 'v0.15', path: '/atlas/v0.15/', latest: false, channel: 'historical', ref: 'v0.15.0' };
	assert.deepEqual(validateManifest([stable, next, preview, old], { assembled: true }), []);
	// Legacy entries (no channel) stay valid outside assembled mode.
	assert.deepEqual(validateManifest([{ label: 'x', version: 'v0.15', path: '/atlas/', latest: true }]), []);
	const { channel: _drop, ...legacyOld } = old;
	assert.match(validateManifest([stable, legacyOld], { assembled: true }).join(), /channel is required/);
	assert.match(validateManifest([{ ...stable, ref: undefined }], { assembled: true }).join(), /release tag ref/);
	assert.match(validateManifest([stable, { ...next, ref: 'feature; rm -rf /' }]).join(), /next ref/);
	assert.match(validateManifest([stable, { ...preview, ref: 'release/0.18.0' }]).join(), /preview ref/);
	assert.match(validateManifest([stable, { ...preview, version: 'v0.17' }]).join(), /like v0\.16-preview/);
	assert.match(validateManifest([stable, { ...next, latest: true }]).join(), /latest must be true exactly/);
	assert.match(validateManifest([stable, { ...old, version: 'v0.16', path: '/atlas/v0.16/', ref: 'v0.16.0' }]).join(), /duplicate (version|path)/);
	assert.match(validateManifest([{ ...stable, aliases: ['/atlas/v0.15/'] }]).join(), /alias/);
	assert.match(validateManifest([stable, next, { ...next }]).join(), /at most one next/);
});

test('release selection keeps the newest patch per minor, caps minors and skips ineligible tags', () => {
	const rel = (tag, extra = {}) => ({ tag_name: tag, draft: false, prerelease: false, ...extra });
	const releases = flattenReleases([
		[rel('v0.9.9'), rel('v0.9.10'), rel('v0.10.0'), rel('v0.11.0', { draft: true })],
		[rel('v0.12.0-rc.1', { prerelease: true }), rel('v0.12.0'), rel('v1.0.0'), rel('nightly'), rel('v0.8.1'), rel('v0.7.0')],
	]);
	const checked = [];
	const { selected, skipped } = selectReleases(releases, {
		maxMinors: 3,
		hasDocs: (tag) => {
			checked.push(tag);
			return tag !== 'v0.10.0';
		},
	});
	assert.deepEqual(selected, [
		{ tag: 'v1.0.0', version: 'v1.0' },
		{ tag: 'v0.12.0', version: 'v0.12' },
		{ tag: 'v0.9.10', version: 'v0.9' },
	]);
	const reasons = Object.fromEntries(skipped.map((s) => [s.tag, s.reason]));
	assert.match(reasons['v0.9.9'], /superseded by v0\.9\.10/);
	assert.match(reasons['v0.11.0'], /draft/);
	assert.match(reasons['v0.12.0-rc.1'], /prerelease/);
	assert.match(reasons.nightly, /not a stable/);
	assert.match(reasons['v0.10.0'], /no \.apm\/docs/);
	assert.match(reasons['v0.8.1'], /retention cap/);
	// Minors beyond the cap are not even checked.
	assert.deepEqual(checked, ['v1.0.0', 'v0.12.0', 'v0.10.0', 'v0.9.10']);
	// A newer patch without a docs site does not hide an older patch that has one.
	const fallback = selectReleases([rel('v0.15.0'), rel('v0.15.1')], { maxMinors: 5, hasDocs: (tag) => tag === 'v0.15.0' });
	assert.deepEqual(fallback.selected, [{ tag: 'v0.15.0', version: 'v0.15' }]);
	assert.match(fallback.skipped.find((x) => x.tag === 'v0.15.1').reason, /no \.apm\/docs/);
	// A failed lookup is an error, never "absent".
	assert.throws(
		() => selectReleases([rel('v0.15.0')], { maxMinors: 5, hasDocs: () => { throw new Error('git failed'); } }),
		/git failed/,
	);
	assert.throws(() => flattenReleases([{ tag_name: 'v1.0.0' }]), /draft\/prerelease/);
});

test('release selection fails closed unless every selected tag commit is on main', (t) => {
	const repo = tempDir(t, 'select-repo');
	const git = (...args) => execFileSync('git', [
		'-c', 'user.name=Atlas Test', '-c', 'user.email=atlas-test@example.invalid',
		'-c', 'commit.gpgsign=false', '-c', 'tag.gpgsign=false', '-C', repo, ...args,
	], { encoding: 'utf8' }).trim();
	git('init', '-q', '-b', 'main');
	mkdirSync(join(repo, '.apm', 'docs'), { recursive: true });
	writeFileSync(join(repo, '.apm', 'docs', 'astro.config.mjs'), '');
	git('add', '-A');
	git('commit', '-q', '-m', 'docs site');
	git('tag', 'v0.15.0');
	const onMain = git('rev-parse', 'HEAD');
	// A stable release tagged on a side branch that never reached main.
	git('checkout', '-q', '-b', 'hotfix');
	writeFileSync(join(repo, 'fix.md'), 'fix\n');
	git('add', '-A');
	git('commit', '-q', '-m', 'off main');
	git('tag', 'v0.16.0');
	const offMain = git('rev-parse', 'HEAD');
	git('checkout', '-q', 'main');

	const work = tempDir(t, 'select-work');
	const config = join(work, 'channels.json');
	writeFileSync(config, JSON.stringify({ maxMinors: 5, previewBranches: [] }));
	const plan = join(work, 'plan.json');
	const rel = (tag, prerelease = false) => ({ tag_name: tag, draft: false, prerelease });
	const select = (releases, main = 'refs/heads/main', repoDir = repo) => {
		rmSync(plan, { force: true });
		writeFileSync(join(work, 'releases.json'), JSON.stringify([releases]));
		return spawnSync(process.execPath, [
			SELECT_SCRIPT, 'select', '--releases', join(work, 'releases.json'), '--repo', repoDir, '--out', plan, '--config', config,
			...(main ? ['--main', main] : []),
		], { encoding: 'utf8' });
	};

	let run = select([rel('v0.15.0')]);
	assert.equal(run.status, 0, run.stderr);
	assert.deepEqual(JSON.parse(readFileSync(plan, 'utf8')).stable, { tag: 'v0.15.0', version: 'v0.15', commit: onMain });
	const link = join(work, 'repo-link');
	symlinkSync(repo, link);
	run = select([rel('v0.15.0')], 'refs/heads/main', `${link}/`);
	assert.equal(run.status, 1);
	assert.match(run.stderr, /repo-link is a symlink/);
	assert.equal(existsSync(plan), false);
	// The off-main release would become /atlas/: refused, and no plan is written.
	run = select([rel('v0.15.0'), rel('v0.16.0')]);
	assert.equal(run.status, 1);
	assert.match(run.stderr, new RegExp(`v0\\.16\\.0 \\(${offMain}\\) not reachable from refs/heads/main`));
	assert.equal(existsSync(plan), false);
	// A main ref that cannot be resolved is an error, never "on main".
	run = select([rel('v0.15.0')], 'refs/remotes/origin/main');
	assert.equal(run.status, 1);
	assert.match(run.stderr, /cannot check .* against refs\/remotes\/origin\/main/);
	assert.match(select([rel('v0.15.0')], null).stderr, /--main is required/);
	// Marking the off-main release a prerelease takes it out of the selection.
	run = select([rel('v0.15.0'), rel('v0.16.0', true)]);
	assert.equal(run.status, 0, run.stderr);
});

test('channels config accepts only release branches as previews', () => {
	assert.deepEqual(checkChannelsConfig({ maxMinors: 5, previewBranches: ['release/0.16.0'] }), {
		maxMinors: 5, previewBranches: ['release/0.16.0'],
	});
	assert.throws(() => checkChannelsConfig({ maxMinors: 0, previewBranches: [] }), /maxMinors/);
	assert.throws(() => checkChannelsConfig({ maxMinors: 5, previewBranches: ['main'] }), /release\/0\.16/);
	assert.throws(() => checkChannelsConfig({ maxMinors: 5, previewBranches: ['release/0.16', 'release/0.16.1'] }), /two preview/);
});

test('release archives round-trip with checksum and metadata checks', (t) => {
	const archive = makeArchive(t);
	const checksumText = checksumLine(archive);
	const parsed = verifyArchive({ archive, checksumText, tag: 'v0.15.0', commit: COMMIT });
	assert.ok(parsed.files.has('root/guide/index.html'));
	assert.ok(parsed.files.has('snapshot/pagefind/pagefind.js'));
	const dest = join(tempDir(t, 'extract'), 'out');
	extractArchive(parsed, dest);
	assert.match(readFileSync(join(dest, 'snapshot', 'index.html'), 'utf8'), /\/atlas\/v0\.15\/guide\//);
	assert.throws(() => extractArchive(parsed, dest), /not empty/);

	assert.throws(() => verifyArchive({ archive, checksumText: checksumText.replace(/^./, (c) => (c === '0' ? '1' : '0')), tag: 'v0.15.0', commit: COMMIT }), /sha256 mismatch/);
	assert.throws(() => verifyArchive({ archive, checksumText, tag: 'v0.15.1', commit: COMMIT }), /tag is v0\.15\.0, expected v0\.15\.1/);
	assert.throws(() => verifyArchive({ archive, checksumText, tag: 'v0.15.0', commit: OTHER }), /commit is/);
	assert.throws(() => parseChecksum(`${'0'.repeat(64)}  other.tar.gz\n`), /names other\.tar\.gz/);
	assert.throws(() => parseChecksum('not a checksum'), new RegExp(CHECKSUM_NAME.replace(/\./g, '\\.')));
});

test('extraction refuses a symlinked or non-directory destination before writing', (t) => {
	const parsed = readArchive(makeArchive(t));
	const work = tempDir(t, 'extract-dest');
	const outside = join(work, 'outside');
	mkdirSync(outside);
	const link = join(work, 'link');
	symlinkSync(outside, link);
	assert.throws(() => extractArchive(parsed, link), /is a symlink/);
	symlinkSync(join(work, 'nowhere'), join(work, 'dangling'));
	assert.throws(() => extractArchive(parsed, join(work, 'dangling')), /is a symlink/);
	writeFileSync(join(work, 'file'), '');
	assert.throws(() => extractArchive(parsed, join(work, 'file')), /is not a directory/);
	// The CLI refuses the destination before it reads the (here missing) archive.
	const cli = spawnSync(process.execPath, [
		ARCHIVE_SCRIPT, 'extract', '--dir', join(work, 'no-archive'), '--tag', 'v0.15.0', '--commit', COMMIT, '--dest', link,
	], { encoding: 'utf8' });
	assert.equal(cli.status, 1);
	assert.match(cli.stderr, /is a symlink/);
	assert.deepEqual(readdirSync(outside), []);
	assert.equal(existsSync(join(work, 'nowhere')), false);
});

test('packing and loading refuse symlinked or non-directory roots', (t) => {
	const work = tempDir(t, 'pack-roots');
	const root = makeBuild(join(work, 'root'), '/atlas/');
	const snapshot = makeBuild(join(work, 'snapshot'), '/atlas/v0.15/');
	// An unrelated tree that a followed root link would pull into the archive.
	const outside = makeBuild(join(work, 'outside'), '/atlas/');
	writeFileSync(join(outside, 'unrelated.txt'), 'not docs');
	const rootLink = join(work, 'root-link');
	const snapshotLink = join(work, 'snapshot-link');
	symlinkSync(outside, rootLink);
	symlinkSync(outside, snapshotLink);
	writeFileSync(join(work, 'file'), '');
	const pack = (rootDir, snapshotDir) => packArchive({ rootDir, snapshotDir, metadata: metadata('v0.15.0') });
	for (const suffix of ['', '/', '//', '/.']) {
		assert.throws(() => pack(rootLink + suffix, snapshot), /root-link is a symlink/);
		assert.throws(() => pack(root, snapshotLink + suffix), /snapshot-link is a symlink/);
	}
	assert.throws(() => pack(join(work, 'file'), snapshot), /file is not a directory/);
	assert.throws(() => pack(root, join(work, 'missing')), /missing does not exist/);
	assert.throws(() => pack('', snapshot), /directory path is required/);
	// The CLI refuses before writing anything to --out.
	const out = join(work, 'out');
	const cli = spawnSync(process.execPath, [
		ARCHIVE_SCRIPT, 'pack', '--root', `${rootLink}/`, '--snapshot', snapshot, '--tag', 'v0.15.0', '--commit', COMMIT, '--out', out,
	], { encoding: 'utf8' });
	assert.equal(cli.status, 1);
	assert.match(cli.stderr, /root-link is a symlink/);
	assert.equal(existsSync(out), false);
	// Real roots still pack, and the archive directory read back must be real too.
	const archive = pack(`${root}/`, `${snapshot}//`);
	assert.ok(readArchive(archive).files.has('root/index.html'));
	const assets = join(work, 'assets');
	mkdirSync(assets);
	writeFileSync(join(assets, ARCHIVE_NAME), archive);
	writeFileSync(join(assets, CHECKSUM_NAME), checksumLine(archive));
	symlinkSync(assets, join(work, 'assets-link'));
	assert.throws(() => loadArchiveDir(`${join(work, 'assets-link')}/`), /assets-link is a symlink/);
	assert.equal(verifyArchive({ ...loadArchiveDir(assets), tag: 'v0.15.0', commit: COMMIT }).metadata.tag, 'v0.15.0');
});

test('ref builds refuse a symlinked .apm, .apm/docs or dist/', (t) => {
	const work = tempDir(t, 'ref-dirs');
	const tree = join(work, 'tree');
	mkdirSync(tree);
	const treeLink = join(work, 'tree-link');
	symlinkSync(tree, treeLink);
	assert.throws(() => siteDirOf(`${treeLink}/`), /tree-link is a symlink/);
	assert.equal(siteDirOf(tree), null, 'no .apm');
	mkdirSync(join(tree, '.apm'));
	assert.equal(siteDirOf(tree), null, 'no .apm/docs');
	const outside = join(work, 'outside');
	mkdirSync(join(outside, 'docs', 'dist'), { recursive: true });
	writeFileSync(join(outside, 'docs', 'dist', 'index.html'), '<html></html>');
	symlinkSync(join(outside, 'docs'), join(tree, '.apm', 'docs'));
	assert.throws(() => siteDirOf(tree), /docs is a symlink/);
	const target = join(work, 'target');
	assert.throws(() => copyDist(join(tree, '.apm', 'docs'), target), /docs is a symlink/);
	rmSync(join(tree, '.apm'), { recursive: true });
	symlinkSync(outside, join(tree, '.apm'));
	assert.throws(() => siteDirOf(tree), /\.apm is a symlink/);
	rmSync(join(tree, '.apm'));
	mkdirSync(join(tree, '.apm', 'docs'), { recursive: true });
	const site = siteDirOf(tree);
	assert.equal(site, join(tree, '.apm', 'docs'));
	// A symlinked dist/ is refused before the target is touched.
	symlinkSync(join(outside, 'docs', 'dist'), join(site, 'dist'));
	assert.throws(() => copyDist(site, target), /dist is a symlink/);
	assert.equal(existsSync(target), false);
	rmSync(join(site, 'dist'));
	makeBuild(join(site, 'dist'), '/atlas/');
	copyDist(site, target);
	assert.ok(existsSync(join(target, 'index.html')));
	assert.ok(existsSync(join(outside, 'docs', 'dist', 'index.html')), 'link target untouched');
});

test('oversized archives are refused before they are read or hashed', async (t) => {
	const dir = tempDir(t, 'oversized');
	// Sparse: one byte over the limit without writing 256 MiB. Its checksum is
	// wrong, so reading and hashing it first would report a mismatch instead.
	writeFileSync(join(dir, ARCHIVE_NAME), '');
	truncateSync(join(dir, ARCHIVE_NAME), LIMITS.compressed + 1);
	writeFileSync(join(dir, CHECKSUM_NAME), `${'0'.repeat(64)}  ${ARCHIVE_NAME}\n`);
	const tooBig = new RegExp(`is ${LIMITS.compressed + 1} bytes; limit ${LIMITS.compressed}`);
	assert.throws(() => loadArchiveDir(dir), tooBig);
	const calls = [];
	await assert.rejects(
		publishReleaseAsset({ repo: 'example-org/atlas', tag: 'v0.15.0', commit: COMMIT, dir, gh: (args) => (calls.push(args), ''), log: () => {} }),
		tooBig,
	);
	assert.deepEqual(calls, [], 'nothing is contacted');
	const cli = spawnSync(process.execPath, [ARCHIVE_SCRIPT, 'verify', '--dir', dir, '--tag', 'v0.15.0', '--commit', COMMIT], { encoding: 'utf8' });
	assert.equal(cli.status, 1);
	assert.match(cli.stderr, tooBig);
	// The checksum file is bounded as well, and both must be regular files.
	const archive = makeArchive(t);
	writeFileSync(join(dir, ARCHIVE_NAME), archive);
	writeFileSync(join(dir, CHECKSUM_NAME), 'x'.repeat(2048));
	assert.throws(() => loadArchiveDir(dir), /limit 1024/);
	writeFileSync(join(dir, CHECKSUM_NAME), checksumLine(archive));
	assert.equal(verifyArchive({ ...loadArchiveDir(dir), tag: 'v0.15.0', commit: COMMIT }).files.size > 0, true);
	rmSync(join(dir, ARCHIVE_NAME));
	mkdirSync(join(dir, ARCHIVE_NAME));
	assert.throws(() => loadArchiveDir(dir), /not a regular file/);
});

test('archive reader rejects traversal, links, special files, duplicates and oversized content', () => {
	const file = (path, data = 'x') => ({ path, data: Buffer.from(data) });
	const cases = [
		[hostile(file('root/../../etc/passwd')), /unsafe path.*"\.\."/],
		[hostile(file('/root/abs.html')), /absolute path/],
		[hostile(file('outside.txt')), /outside metadata\.json/],
		[hostile({ path: 'root/link', type: '2', linkname: '/etc/passwd' }), /link entry/],
		[hostile({ path: 'root/hard', type: '1', linkname: 'root/index.html' }), /link entry/],
		[hostile({ path: 'root/dev', type: '3' }), /unsupported type "3"/],
		[hostile({ path: 'root/fifo', type: '6' }), /unsupported type "6"/],
		[hostile(file('root/index.html')), /duplicate entry/],
		[hostile(file('root/a'), file('root/a/b')), /both a file and a directory/],
		[gzipSync(tarBuffer([META, ...INDEXES]).subarray(0, 1024 * 3)), /end-of-archive|truncated/],
		[gzipSync(tarBuffer([META, INDEXES[0]])), /snapshot\/index\.html is missing/],
		[gzipSync(tarBuffer(INDEXES)), /metadata\.json is missing/],
		[Buffer.from('not gzip'), /cannot decompress/],
	];
	for (const [archive, pattern] of cases) assert.throws(() => readArchive(archive), pattern);
	const limits = { compressed: 1 << 20, total: 1 << 20, file: 64, entries: 100 };
	assert.throws(() => readArchive(hostile(file('root/big.html', 'x'.repeat(65))), limits), /limit 64/);
	assert.throws(() => readArchive(hostile(...Array.from({ length: 101 }, (_, i) => file(`root/f${i}`))), { ...limits, file: 1024 }), /more than 100 entries/);
	const bomb = gzipSync(tarBuffer([META, ...INDEXES, file('root/zeros', '\0'.repeat(4 << 20))]));
	assert.throws(() => readArchive(bomb, { ...limits, file: 8 << 20 }), /cannot decompress|exceeds/);
	// What the packer writes is always readable.
	assert.equal(readArchive(hostile(file('root/ok.html'))).files.size, 4);
});

test('the assembler places versions, rewrites SEO tags and validates the tree', (t) => {
	const work = tempDir(t, 'assemble');
	const { plan, releases, next, previews } = makeSiteInputs(work);
	const out = join(work, 'site');
	const manifest = assemble({ plan, releasesDir: releases, out, nextDir: next, nextRef: OTHER, previewsDir: previews });
	assert.deepEqual(manifest.map((e) => [e.path, e.channel, e.ref]), [
		['/atlas/', 'stable', 'v0.16.1'],
		['/atlas/next/', 'next', OTHER],
		['/atlas/preview/v0.17/', 'preview', 'release/0.17.0'],
		['/atlas/v0.15/', 'historical', 'v0.15.0'],
	]);
	const read = (p) => readFileSync(join(out, p), 'utf8');
	assert.deepEqual(JSON.parse(read('versions.json')), manifest);
	assert.equal(existsSync(join(out, 'next', 'versions.json')), false);
	assert.match(read('latest/index.html'), /http-equiv="refresh" content="0; url=\/atlas\/"/);
	// Historical canonicals point at the stable page when it exists, else stay put.
	assert.match(read('v0.15/guide/index.html'), new RegExp(`canonical" href="${SITE_ORIGIN}/atlas/guide/"`));
	assert.match(read('v0.16/index.html'), new RegExp(`canonical" href="${SITE_ORIGIN}/atlas/"`));
	assert.match(read('v0.15/only-old/index.html'), new RegExp(`canonical" href="${SITE_ORIGIN}/atlas/v0.15/only-old/"`));
	assert.match(read('next/index.html'), /<meta name="robots" content="noindex, follow">/);
	assert.match(read('preview/v0.17/guide/index.html'), /noindex/);
	assert.match(read('index.html'), /canonical" href="[^"]*\/atlas\/"/);
	assert.doesNotMatch(read('index.html'), /noindex/);
	assert.ok(existsSync(join(out, '404.html')));
	assert.deepEqual(validateSite(out), []);

	// The stable minor's permanent alias (/atlas/v0.16/) needs its own Pagefind
	// index; the /atlas/latest/ redirect does not.
	rmSync(join(out, 'v0.16', 'pagefind'), { recursive: true });
	assert.deepEqual(validateSite(out), ['/atlas/v0.16/: missing its own Pagefind index (pagefind/pagefind.js)']);

	// Validation fails closed on broken links, symlinks, size and missing roots.
	writeFileSync(join(out, 'next', 'broken.html'), '<a href="/atlas/next/missing/">x</a><a href="/elsewhere/">y</a>');
	symlinkSync('/etc', join(out, 'v0.15', 'escape'));
	const problems = validateSite(out, { maxBytes: 10 }).join('\n');
	assert.match(problems, /\/atlas\/next\/missing\/ does not exist/);
	assert.match(problems, /leaves \/atlas\//);
	assert.match(problems, /v0\.15\/escape: not a regular file/);
	assert.match(problems, /GitHub Pages allows 10/);
	rmSync(join(out, 'v0.15'), { recursive: true });
	assert.match(validateSite(out).join('\n'), /\/atlas\/v0\.15\/ has no index\.html/);

	// Builds that carry symlinks, reserved names or the wrong metadata are refused.
	symlinkSync('/etc', join(next, 'escape'));
	assert.throws(() => assemble({ plan, releasesDir: releases, out: join(work, 'site2'), nextDir: next, previewsDir: previews }), /symlinks/);
	rmSync(join(next, 'escape'));
	mkdirSync(join(releases, 'v0.16.1', 'root', 'next'));
	assert.throws(() => assemble({ plan, releasesDir: releases, out: join(work, 'site3') }), /reserved top-level names: next/);
	rmSync(join(releases, 'v0.16.1', 'root', 'next'), { recursive: true });
	const wrongCommit = { ...plan, stable: { ...plan.stable, commit: OTHER } };
	assert.throws(() => assemble({ plan: wrongCommit, releasesDir: releases, out: join(work, 'site4') }), /commit is/);
});

test('invalid plans cannot create the site or copy builds outside it', (t) => {
	const work = tempDir(t, 'assemble-plan');
	const { plan, releases, previews } = makeSiteInputs(join(work, 'inputs'));
	// Keep both levels above --out inside this test's private directory.
	const out = join(work, 'stage', 'site');
	const tree = () => readdirSync(work, { recursive: true }).sort();
	const before = tree();
	const reject = (badPlan, field, value) => {
		assert.throws(() => assemble({ plan: badPlan, releasesDir: releases, previewsDir: previews, out }), (error) => {
			assert.ok(error.message.startsWith(`invalid plan: ${field} `), error.message);
			assert.ok(error.message.includes(`got ${JSON.stringify(value)}`), error.message);
			return true;
		});
		assert.equal(existsSync(out), false);
		assert.deepEqual(tree(), before);
	};
	for (const version of ['../../escaped', 'v0.15/../../escaped2', join(work, 'absolute'), 'v0.14']) {
		reject({ ...plan, historical: [{ ...plan.historical[0], version }] }, 'historical[0].version', version);
	}
	reject({ ...plan, stable: { ...plan.stable, tag: '../x' } }, 'stable.tag', '../x');
	reject({ ...plan, previews: [{ version: '../../pv' }] }, 'previews[0].version', '../../pv');
	reject({ historical: [] }, 'stable', undefined);
});

test('the entire plan is checked before looking up even the releases directory', (t) => {
	const work = tempDir(t, 'plan-first');
	const stable = { tag: 'v0.16.1', version: 'v0.16' };
	const plan = { stable, historical: [] };
	const run = (input) => assemble({ plan: input, releasesDir: join(work, 'missing'), out: join(work, 'site') });
	assert.throws(() => run(null), /invalid plan: plan/);
	assert.throws(() => run({ stable }), /invalid plan: historical/);
	assert.throws(() => run({ ...plan, previews: null }), /invalid plan: previews/);
	assert.throws(() => run({ ...plan, historical: [null] }), /historical\[0\] must be an object/);
	assert.throws(() => run({ ...plan, historical: [stable] }), /historical\[0\]\.tag must be unique/);
	assert.throws(() => run({ ...plan, historical: [{ ...stable, tag: 'v0.16.2' }] }), /historical\[0\]\.version must be unique/);
	const preview = { version: 'v0.17' };
	assert.throws(() => run({ ...plan, previews: [preview, preview] }), /previews\[1\]\.version must be unique/);
	for (const branch of ['main', 'release/0.18', ['release/0.17']]) {
		assert.throws(() => run({ ...plan, previews: [{ ...preview, branch }] }), /invalid plan: previews\[0\]\.branch/);
	}
});

test('a version-only preview uses the minor release branch in the manifest', (t) => {
	const work = tempDir(t, 'preview-minor');
	const { plan, releases, previews } = makeSiteInputs(work);
	const manifest = assemble({
		plan: { ...plan, previews: [{ version: 'v0.17' }] },
		releasesDir: releases, previewsDir: previews, out: join(work, 'site'),
	});
	assert.equal(manifest.find((entry) => entry.channel === 'preview').ref, 'release/0.17');
});

test('the assembler refuses symlinked input roots before reading, copying or rewriting them', (t) => {
	const work = tempDir(t, 'assemble-links');
	const { plan, releases, next, previews } = makeSiteInputs(work);
	const run = (out) => assemble({ plan, releasesDir: `${releases}/`, out, nextDir: `${next}/`, nextRef: OTHER, previewsDir: `${previews}/` });
	const empty = join(work, 'empty');
	mkdirSync(empty);
	symlinkSync(empty, join(work, 'site-link'));
	assert.throws(() => run(`${join(work, 'site-link')}/`), /site-link is a symlink/);
	assert.deepEqual(readdirSync(empty), []);
	const snapshot = join(releases, 'v0.15.0', 'snapshot');
	const cases = [
		[next, /next is a symlink/],
		[snapshot, /snapshot is a symlink/],
		[join(releases, 'v0.16.1'), /v0\.16\.1 is a symlink/],
		[join(previews, 'v0.17'), /v0\.17 is a symlink/],
		[previews, /previews is a symlink/],
		[releases, /releases is a symlink/],
	];
	cases.forEach(([dir, pattern], i) => {
		renameSync(dir, `${dir}-real`);
		symlinkSync(`${dir}-real`, dir);
		const out = join(work, `site${i}`);
		assert.throws(() => run(out), pattern);
		assert.equal(existsSync(out), false, `${dir}: nothing is written`);
		rmSync(dir);
		renameSync(`${dir}-real`, dir);
	});
	// The link targets were never mutated: their versions.json survives, no
	// noindex was added and historical canonicals were not rewritten.
	for (const dir of [next, snapshot, join(previews, 'v0.17')]) {
		assert.ok(existsSync(join(dir, 'versions.json')), `${dir}/versions.json`);
		assert.doesNotMatch(readFileSync(join(dir, 'index.html'), 'utf8'), /noindex/);
	}
	assert.match(readFileSync(join(snapshot, 'guide', 'index.html'), 'utf8'), new RegExp(`canonical" href="${SITE_ORIGIN}/atlas/v0.15/guide/"`));
	// With real directories restored, the same inputs assemble cleanly.
	assert.equal(run(join(work, 'site-ok')).length, 4);
});

test('a 404 page keeps its unserved canonical link whatever the attribute order', (t) => {
	const canonical = `${SITE_ORIGIN}/atlas/404/`;
	const links = [
		`<link rel="canonical" href="${canonical}">`,
		`<link href="${canonical}" rel="canonical">`,
		`<link href="${canonical}" data-note="a > b" rel='canonical'/>`,
	];
	for (const link of links) {
		assert.deepEqual(htmlRefs(`<head>${link}</head><a href="/atlas/">Home</a>`, '404.html'), ['/atlas/'], link);
		// Only 404 pages are exempt.
		assert.deepEqual(htmlRefs(`<head>${link}</head>`, 'guide/index.html'), [canonical], link);
	}
	// End to end: a stable 404.html with rel after href assembles cleanly.
	const work = tempDir(t, 'assemble-404');
	const { plan, releases, next, previews } = makeSiteInputs(work);
	writeFileSync(join(releases, 'v0.16.1', 'root', '404.html'), `<html><head>${links[1]}</head><body><a href="/atlas/">Home</a></body></html>`);
	const out = join(work, 'site');
	assemble({ plan, releasesDir: releases, out, nextDir: next, nextRef: OTHER, previewsDir: previews });
	assert.match(readFileSync(join(out, '404.html'), 'utf8'), /\/atlas\/404\/" rel="canonical"/);
	assert.deepEqual(validateSite(out), []);
});

test('canonical and noindex rewrites leave unrelated tags alone', () => {
	const pages = new Set(['guide/index.html']);
	const html = `<link rel="stylesheet" href="${SITE_ORIGIN}/atlas/v0.15/guide/"><link href="${SITE_ORIGIN}/atlas/v0.15/guide/#x" rel="canonical">`;
	assert.equal(
		rewriteCanonical(html, '/atlas/v0.15/', pages),
		`<link rel="stylesheet" href="${SITE_ORIGIN}/atlas/v0.15/guide/"><link href="${SITE_ORIGIN}/atlas/guide/" rel="canonical">`,
	);
	const indexed = '<html><head><meta name="robots" content="noindex"></head></html>';
	assert.equal(ensureNoindex(indexed), indexed);
	assert.equal(ensureNoindex('<html><head lang="en"></head></html>'), '<html><head lang="en"><meta name="robots" content="noindex, follow"></head></html>');
});

test('release asset upload waits for publication, is write-once and verifies what it finds', async (t) => {
	const good = tempDir(t, 'asset-good');
	const archive = makeArchive(t);
	writeFileSync(join(good, ARCHIVE_NAME), archive);
	writeFileSync(join(good, CHECKSUM_NAME), checksumLine(archive));
	const bad = tempDir(t, 'asset-bad');
	writeFileSync(join(bad, ARCHIVE_NAME), archive);
	writeFileSync(join(bad, CHECKSUM_NAME), `${'0'.repeat(64)}  ${ARCHIVE_NAME}\n`);

	/** Fake gh: `views` are successive release states (null = not found); `remote` is what download returns. */
	const fake = ({ views, remote = good, uploadFails = false }) => {
		const calls = [];
		let i = 0;
		const gh = (args) => {
			calls.push(args.join(' '));
			if (args[1] === 'view') {
				const state = views[Math.min(i++, views.length - 1)];
				if (state === null) throw Object.assign(new Error('x'), { stderr: 'release not found' });
				return JSON.stringify(state);
			}
			if (args[1] === 'download') {
				const dest = args[args.indexOf('--dir') + 1];
				for (const name of [ARCHIVE_NAME, CHECKSUM_NAME]) copyFileSync(join(remote, name), join(dest, name));
				return '';
			}
			if (args[1] === 'upload' && uploadFails) throw Object.assign(new Error('x'), { stderr: 'already exists' });
			return '';
		};
		return { gh, calls };
	};
	const published = (assets = [], extra = {}) => ({ isDraft: false, isPrerelease: false, assets: assets.map((name) => ({ name })), ...extra });
	const both = [ARCHIVE_NAME, CHECKSUM_NAME];
	const run = (gh, extra = {}) => publishReleaseAsset({
		repo: 'example-org/atlas', tag: 'v0.15.0', commit: COMMIT, dir: good, gh, log: () => {}, wait: async () => {}, pollMs: 1, waitMs: 1000, ...extra,
	});

	let f = fake({ views: [null, { ...published(), isDraft: true }, published()] });
	assert.deepEqual(await run(f.gh), { uploaded: true, reason: 'uploaded' });
	assert.equal(f.calls.filter((c) => c.startsWith('release view')).length, 3);
	assert.ok(f.calls.some((c) => c.startsWith('release upload') && !c.includes('--clobber')));

	f = fake({ views: [{ ...published(), isDraft: true }] });
	await assert.rejects(run(f.gh, { waitMs: 0 }), /not published within/);
	assert.ok(!f.calls.some((c) => c.startsWith('release upload')));

	f = fake({ views: [published([], { isPrerelease: true })] });
	assert.deepEqual(await run(f.gh), { uploaded: false, reason: 'prerelease' });

	f = fake({ views: [published(both)] });
	assert.deepEqual(await run(f.gh), { uploaded: false, reason: 'exists' });
	assert.ok(!f.calls.some((c) => c.startsWith('release upload')));

	await assert.rejects(run(fake({ views: [published(both)], remote: bad }).gh), /invalid.*sha256 mismatch/s);
	await assert.rejects(run(fake({ views: [published([ARCHIVE_NAME])] }).gh), /only docs-site\.tar\.gz/);

	f = fake({ views: [published(both)], remote: bad });
	assert.deepEqual(await run(f.gh, { replace: true }), { uploaded: true, reason: 'replaced' });
	assert.ok(f.calls.some((c) => c.startsWith('release upload') && c.includes('--clobber')));

	assert.deepEqual(await run(fake({ views: [published()], uploadFails: true }).gh), { uploaded: false, reason: 'exists' });
	await assert.rejects(run(fake({ views: [published()], uploadFails: true, remote: bad }).gh), /upload to v0\.15\.0 failed/);
	// The local archive itself must verify before anything is contacted.
	await assert.rejects(run(fake({ views: [published()] }).gh, { dir: bad }), /sha256 mismatch/);
});

test('the version switcher follows only the reader\'s last choice', async () => {
	const location = { pathname: '/atlas/v0.15/guide/', hash: '#top' };
	const base = '/atlas/v0.15/';
	const setup = (fetch) => {
		const visits = [];
		return { visits, switchTo: createVersionSwitch({ fetch, navigate: (url) => visits.push(url), location }) };
	};

	// A server that ignores the abort: the superseded probe still answers, last.
	const probes = [];
	let s = setup((url, init) => new Promise((resolve) => probes.push({ url, signal: init.signal, resolve })));
	const first = s.switchTo('/atlas/v0.14/', base);
	const second = s.switchTo('/atlas/next/', base);
	assert.deepEqual(probes.map((p) => [p.url, p.signal.aborted]), [['/atlas/v0.14/guide/', true], ['/atlas/next/guide/', false]]);
	probes[1].resolve({ ok: true });
	await second;
	probes[0].resolve({ ok: true });
	await first;
	assert.deepEqual(s.visits, ['/atlas/next/guide/#top']);

	// A fetch that rejects on abort does not fall back to the superseded version's home.
	const answers = [];
	s = setup((_url, init) => new Promise((resolve, reject) => {
		init.signal.addEventListener('abort', () => reject(new Error('aborted')));
		answers.push(resolve);
	}));
	const older = s.switchTo('/atlas/v0.14/', base);
	const newer = s.switchTo('/atlas/next/', base);
	await older;
	answers[1]({ ok: false });
	await newer;
	assert.deepEqual(s.visits, ['/atlas/next/']);

	// A single choice: missing page -> version home; offline -> version home.
	s = setup(async () => ({ ok: false }));
	await s.switchTo('/atlas/v0.14/', base);
	assert.deepEqual(s.visits, ['/atlas/v0.14/']);
	s = setup(async () => { throw new Error('offline'); });
	await s.switchTo('/atlas/v0.14/', base);
	assert.deepEqual(s.visits, ['/atlas/v0.14/']);
});
