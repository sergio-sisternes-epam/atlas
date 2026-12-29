import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { resolveUrl } from './check-links.mjs';
import { scan } from './check-sanitise.mjs';
import { SITE_DIR, walk } from './lib.mjs';
import { checkManifest, readManifest } from './versions.mjs';
import {
	DEFAULTS,
	SITE_ORIGIN,
	isCrossVersionRoot,
	rebaseHref,
	rebaseLinksHastPlugin,
	resolveDocsEnv,
	resolveDraftRelease,
	validateManifest,
} from '../src/lib/versioning.mjs';

test('relative and anchored links resolve against the page URL', () => {
	assert.deepEqual(resolveUrl('../cli/compile/#exit-codes', '/atlas/reference/diagnostics/'), {
		path: '/atlas/reference/cli/compile/',
		hash: 'exit-codes',
	});
	assert.deepEqual(resolveUrl('#top', '/atlas/'), { path: '/atlas/', hash: 'top' });
});

test('docs checks refuse symlinked and non-directory input roots', (t) => {
	const dir = mkdtempSync(join(tmpdir(), 'atlas-docs-walk-'));
	t.after(() => rmSync(dir, { recursive: true, force: true }));
	const src = join(dir, 'src');
	const link = join(dir, 'link');
	mkdirSync(src);
	writeFileSync(join(src, 'index.html'), '');
	symlinkSync(src, link);
	assert.throws(() => walk(link), /link is a symlink/);
	assert.throws(() => walk(`${link}/`), /link is a symlink/);
	assert.throws(() => walk(join(src, 'index.html')), /not a directory/);
	assert.deepEqual(walk(`${src}/`), [join(src, 'index.html')]);
	writeFileSync(join(src, 'versions.json'), '[]');
	assert.throws(() => readManifest(join(link, 'versions.json')), /link is a symlink/);
});

test('dist checks same-origin pages, assets and fragments but skips other origins and version roots', (t) => {
	const dir = mkdtempSync(join(tmpdir(), 'atlas-docs-links-'));
	t.after(() => rmSync(dir, { recursive: true, force: true }));
	const files = [
		'scripts/check-links.mjs', 'scripts/lib.mjs', 'scripts/real-dir.mjs', 'scripts/versions.mjs',
		'src/lib/versioning.mjs', 'public/versions.json',
	];
	for (const file of files) {
		cpSync(join(SITE_DIR, file), join(dir, file));
	}
	mkdirSync(join(dir, 'dist'));
	writeFileSync(join(dir, 'dist/icon.svg'), '<svg/>');
	const check = (html, env = {}) => {
		writeFileSync(join(dir, 'dist/index.html'), html);
		return spawnSync(process.execPath, ['scripts/check-links.mjs'], {
			cwd: dir, encoding: 'utf8', env: { ...process.env, ...DEFAULTS, ...env },
		});
	};
	const host = new URL(SITE_ORIGIN).host;
	const broken = check(`
		<a href="${SITE_ORIGIN}/atlas/missing/">Missing</a>
		<img src="//${host}/atlas/missing.svg">
		<a href="${SITE_ORIGIN}/atlas/#absent">Missing anchor</a>
		<a href="//${host}/outside/">Outside the base</a>`);
	assert.equal(broken.status, 1, broken.stderr);
	assert.match(broken.stderr, /\/atlas\/missing\/ does not exist/);
	assert.match(broken.stderr, /\/atlas\/missing\.svg does not exist/);
	assert.match(broken.stderr, /#absent is not an id/);
	assert.match(broken.stderr, /leaves the site base/);

	const snapshot = check(`
		<a id="top" href="//${host}/atlas/v0.14/#top">Top</a>
		<img src="${SITE_ORIGIN}/atlas/v0.14/icon.svg">
		<a href="${SITE_ORIGIN}/atlas/">Latest</a>
		<a href="https://${host}:8443/missing/">Other port</a>
		<a href="http://${host}/missing/">Other scheme</a>
		<a href="//example.org/">External</a>
		<a href="mailto:docs@example.org">Email</a>`,
		{ DOCS_BASE: '/atlas/v0.14/', DOCS_VERSION: 'v0.14', DOCS_IS_LATEST: 'false' });
	assert.equal(snapshot.status, 0, snapshot.stderr);
	assert.match(snapshot.stdout, /2 internal links and assets/);

	renameSync(join(dir, 'dist'), join(dir, 'other'));
	symlinkSync(join(dir, 'other'), join(dir, 'dist'));
	const linked = spawnSync(process.execPath, ['scripts/check-links.mjs'], { cwd: dir, encoding: 'utf8' });
	assert.equal(linked.status, 2);
	assert.match(linked.stderr, /dist is a symlink/);
});

test('sanitiser flags secrets and real addresses but not versions or examples', () => {
	const ids = (text) => scan(text).map((h) => h.id);
	assert.deepEqual(ids('atlas 0.14.2 / jdex 0.1.1 and v0.13.0-beta.13'), []);
	assert.deepEqual(ids('reach me at someone@example.org'), []);
	assert.deepEqual(ids('host 10.20.30.40'), ['ipv4']);
	assert.deepEqual(ids('op://vault/item/field'), ['secret-store-ref']);
	assert.deepEqual(ids(`token ghp_${'a'.repeat(36)}`), ['github-token']);
	assert.deepEqual(ids('path /home/alice/project'), ['home-path']);
});

test('sanitiser detects project and service-account keys with URL-safe characters', () => {
	for (const prefix of ['sk-proj-', 'sk-svcacct-']) {
		const key = prefix + 'FAKE_key-123-'.repeat(2);
		assert.deepEqual(scan(key), [{ id: 'openai-style-key', index: 0, match: key }]);
	}
});

test('sanitiser exempts only complete example and noreply domains', () => {
	for (const address of ['someone@example.org.company.test', 'someone@example.org-company.test', 'bot@users.noreply.github.com.test']) {
		assert.deepEqual(scan(address), [{ id: 'email', index: 0, match: address }]);
	}
	assert.deepEqual(scan('Contact someone@example.org, <bot@users.noreply.github.com> or someone@example.net.'), []);
});

test('versions manifest is valid and matches the default DOCS_VERSION', () => {
	assert.deepEqual(checkManifest(readManifest()), []);
});

test('manifest validation rejects unsafe or inconsistent entries', () => {
	const latest = { label: 'v0.16 (latest)', version: 'v0.16', path: '/atlas/', latest: true };
	const old = { label: 'v0.15', version: 'v0.15', path: '/atlas/v0.15/', latest: false, ref: 'v0.15.0' };
	assert.deepEqual(validateManifest([latest, old]), []);
	assert.match(validateManifest([]).join(), /non-empty/);
	assert.match(validateManifest([old]).join(), /exactly one entry must be latest/);
	assert.match(validateManifest([latest, { ...old, ref: 'v0.15.0; rm -rf /' }]).join(), /release tag ref/);
	assert.match(validateManifest([latest, { ...old, ref: 'v0.14.2' }]).join(), /does not belong to v0\.15/);
	assert.match(validateManifest([latest, { ...old, path: '/atlas/old/' }]).join(), /path must be \/atlas\/v0\.15\//);
	assert.match(validateManifest([{ ...latest, path: '/atlas/v0.16/' }]).join(), /latest entry must use path/);
	assert.match(validateManifest([latest, { ...old, version: 'v0.16' }]).join(), /duplicate version/);
	assert.match(checkManifest([latest], 'v0.15').join(), /defaults DOCS_VERSION to v0\.15/);
});

test('docs env defaults to the latest build at /atlas/ and guards snapshot bases', () => {
	assert.deepEqual(resolveDocsEnv({}), {
		base: '/atlas/', version: 'v0.15', isLatest: true, channel: 'stable', key: 'v0.15', siteRoot: '/atlas/',
	});
	assert.deepEqual(resolveDocsEnv({ DOCS_BASE: '/atlas/v0.14/', DOCS_VERSION: 'v0.14', DOCS_IS_LATEST: 'false' }), {
		base: '/atlas/v0.14/',
		version: 'v0.14',
		isLatest: false,
		channel: 'historical',
		key: 'v0.14',
		siteRoot: '/atlas/',
	});
	assert.throws(() => resolveDocsEnv({ DOCS_IS_LATEST: 'false' }), /always serves the latest/);
	assert.throws(() => resolveDocsEnv({ DOCS_BASE: '/atlas/v0.13/', DOCS_VERSION: 'v0.14' }), /DOCS_BASE must be/);
	assert.throws(() => resolveDocsEnv({ DOCS_BASE: '/other/' }), /DOCS_BASE must be/);
	assert.throws(() => resolveDocsEnv({ DOCS_VERSION: '0.15' }), /DOCS_VERSION/);
	assert.throws(() => resolveDocsEnv({ DOCS_IS_LATEST: 'yes' }), /DOCS_IS_LATEST/);
});

test('draft notice shows only on the latest build and stays separate from snapshots', () => {
	assert.equal(resolveDraftRelease({ DOCS_DRAFT_RELEASE: 'v0.15.0' }), 'v0.15.0');
	assert.equal(resolveDraftRelease({ DOCS_DRAFT_RELEASE: '' }), null);
	const snapshot = { DOCS_BASE: '/atlas/v0.14/', DOCS_VERSION: 'v0.14', DOCS_IS_LATEST: 'false' };
	assert.equal(resolveDraftRelease({ ...snapshot, DOCS_DRAFT_RELEASE: 'v0.14.9' }), null);
	assert.throws(() => resolveDraftRelease({ DOCS_DRAFT_RELEASE: 'v0.16.0' }), /does not belong to v0\.15/);
	assert.throws(() => resolveDraftRelease({ DOCS_DRAFT_RELEASE: 'next' }), /DOCS_DRAFT_RELEASE/);
});

test('snapshot builds rebase /atlas/ links and skip other versions in link checks', () => {
	assert.equal(rebaseHref('/atlas/concepts/jdex/#ids', '/atlas/'), '/atlas/concepts/jdex/#ids');
	assert.equal(rebaseHref('/atlas/concepts/jdex/#ids', '/atlas/v0.14/'), '/atlas/v0.14/concepts/jdex/#ids');
	assert.equal(rebaseHref('/atlas/v0.14/reference/', '/atlas/v0.14/'), '/atlas/v0.14/reference/');
	assert.equal(rebaseHref('https://example.org/atlas/', '/atlas/v0.14/'), 'https://example.org/atlas/');
	const set = [];
	const ctx = { setProperty: (node, key, value) => set.push([node.tag, key, value]) };
	const plugin = rebaseLinksHastPlugin('/atlas/v0.14/');
	plugin.element.visit({ tag: 'a', properties: { href: '/atlas/reference/' } }, ctx);
	plugin.element.visit({ tag: 'a', properties: { href: 'https://example.org/' } }, ctx);
	plugin.mdxJsxFlowElement.visit({ tag: 'LinkCard', attributes: [{ name: 'href', value: '/atlas/guides/' }] }, ctx);
	assert.deepEqual(set, [
		['a', 'href', '/atlas/v0.14/reference/'],
		['LinkCard', 'href', '/atlas/v0.14/guides/'],
	]);
	const manifest = [
		{ label: 'latest', version: 'v0.15', path: '/atlas/', latest: true },
		{ label: 'v0.14', version: 'v0.14', path: '/atlas/v0.14/', latest: false, ref: 'v0.14.2' },
	];
	assert.equal(isCrossVersionRoot('/atlas/', '/atlas/v0.14/', manifest), true);
	assert.equal(isCrossVersionRoot('/atlas/v0.14/', '/atlas/', manifest), true);
	assert.equal(isCrossVersionRoot('/atlas/', '/atlas/', manifest), false);
	assert.equal(isCrossVersionRoot('/atlas/concepts/', '/atlas/v0.14/', manifest), false);
});
