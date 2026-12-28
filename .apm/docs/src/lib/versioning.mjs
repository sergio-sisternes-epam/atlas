// Versioned-docs helpers shared by astro.config.mjs, the header components,
// the dist checks and the snapshot builder. Dependency-free on purpose.
//
// Model: /atlas/ always serves the latest docs (built from main). Each older
// release is a snapshot built from its git tag into /atlas/<version>/, so the
// Markdown is never duplicated on main. public/versions.json lists them all.

export const SITE_ORIGIN = 'https://sergio-sisternes-epam.github.io';
/** URL prefix every Atlas docs build lives under. */
export const SITE_ROOT = '/atlas/';

export const DEFAULTS = Object.freeze({
	DOCS_BASE: SITE_ROOT,
	DOCS_VERSION: 'v0.15',
	DOCS_IS_LATEST: 'true',
	// Untagged release the latest docs describe; '' once that release is tagged.
	DOCS_DRAFT_RELEASE: 'v0.15.0',
});

const VERSION_RE = /^v\d+\.\d+$/;
const TAG_RE = /^v(\d+)\.(\d+)\.\d+$/;

/**
 * @typedef {{ base: string, version: string, isLatest: boolean, siteRoot: string }} DocsEnv
 * @typedef {{ label: string, version: string, path: string, latest: boolean, ref?: string }} VersionEntry
 */

/**
 * Resolve DOCS_BASE, DOCS_VERSION and DOCS_IS_LATEST (with defaults) and reject
 * combinations that would publish a build at the wrong path.
 * @param {Record<string, string | undefined>} env
 * @returns {DocsEnv}
 */
export function resolveDocsEnv(env) {
	const base = env.DOCS_BASE || DEFAULTS.DOCS_BASE;
	const version = env.DOCS_VERSION || DEFAULTS.DOCS_VERSION;
	const latestRaw = (env.DOCS_IS_LATEST || DEFAULTS.DOCS_IS_LATEST).trim().toLowerCase();

	if (!VERSION_RE.test(version)) {
		throw new Error(`DOCS_VERSION must look like v0.15, got "${version}"`);
	}
	if (latestRaw !== 'true' && latestRaw !== 'false') {
		throw new Error(`DOCS_IS_LATEST must be "true" or "false", got "${latestRaw}"`);
	}
	const isLatest = latestRaw === 'true';
	if (base !== SITE_ROOT && base !== versionPath(version)) {
		throw new Error(`DOCS_BASE must be ${SITE_ROOT} or ${versionPath(version)}, got "${base}"`);
	}
	if (!isLatest && base === SITE_ROOT) {
		throw new Error(`${SITE_ROOT} always serves the latest docs; build older versions into ${versionPath(version)}`);
	}
	return { base, version, isLatest, siteRoot: SITE_ROOT };
}

/**
 * The draft release named by the latest build's draft notice, or null when
 * there is none. Independent of the older-version banner: snapshot builds
 * never show it, and DOCS_DRAFT_RELEASE="" turns it off on the latest build.
 * @param {Record<string, string | undefined>} env
 * @returns {string | null}
 */
export function resolveDraftRelease(env) {
	const docs = resolveDocsEnv(env);
	if (!docs.isLatest) return null;
	const release = (env.DOCS_DRAFT_RELEASE ?? DEFAULTS.DOCS_DRAFT_RELEASE).trim();
	if (release === '') return null;
	const tag = TAG_RE.exec(release);
	if (!tag) throw new Error(`DOCS_DRAFT_RELEASE must look like v0.15.0 or be empty, got "${release}"`);
	if (`v${tag[1]}.${tag[2]}` !== docs.version) {
		throw new Error(`DOCS_DRAFT_RELEASE ${release} does not belong to ${docs.version}`);
	}
	return release;
}

/** @param {string} version */
export function versionPath(version) {
	return `${SITE_ROOT}${version}/`;
}

/**
 * Validate the versions manifest. Returns a list of problems (empty when valid).
 * @param {unknown} manifest
 * @returns {string[]}
 */
export function validateManifest(manifest) {
	if (!Array.isArray(manifest) || manifest.length === 0) return ['manifest must be a non-empty array'];
	const problems = [];
	const versions = new Set();
	const paths = new Set();
	let latestCount = 0;
	manifest.forEach((raw, i) => {
		const at = `entry ${i}`;
		if (typeof raw !== 'object' || raw === null) {
			problems.push(`${at}: must be an object`);
			return;
		}
		const entry = /** @type {Record<string, unknown>} */ (raw);
		const { label, version, path, latest, ref } = entry;
		if (typeof label !== 'string' || label.trim() === '') problems.push(`${at}: label must be a non-empty string`);
		if (typeof version !== 'string' || !VERSION_RE.test(version)) {
			problems.push(`${at}: version must look like v0.15`);
			return;
		}
		if (typeof latest !== 'boolean') problems.push(`${at}: latest must be a boolean`);
		if (versions.has(version)) problems.push(`${at}: duplicate version ${version}`);
		versions.add(version);
		if (typeof path === 'string') {
			if (paths.has(path)) problems.push(`${at}: duplicate path ${path}`);
			paths.add(path);
		}
		if (latest === true) {
			latestCount += 1;
			if (path !== SITE_ROOT) problems.push(`${at}: the latest entry must use path ${SITE_ROOT}`);
			if (ref !== undefined) problems.push(`${at}: the latest entry is built from main and must not set ref`);
		} else {
			if (path !== versionPath(version)) problems.push(`${at}: path must be ${versionPath(version)}`);
			const tag = typeof ref === 'string' ? TAG_RE.exec(ref) : null;
			if (!tag) problems.push(`${at}: older versions need a release tag ref such as ${version}.0`);
			else if (`v${tag[1]}.${tag[2]}` !== version) problems.push(`${at}: ref ${ref} does not belong to ${version}`);
		}
	});
	if (latestCount !== 1) problems.push(`exactly one entry must be latest (found ${latestCount})`);
	return problems;
}

/**
 * Rewrite a root-absolute docs link (written as /atlas/...) so it stays inside
 * the current build's base. Other links are returned unchanged.
 * @param {string} href
 * @param {string} base
 */
export function rebaseHref(href, base) {
	if (base === SITE_ROOT || !href.startsWith(SITE_ROOT) || href.startsWith(base)) return href;
	return base + href.slice(SITE_ROOT.length);
}

/**
 * True when `path` is the root of another published version. Those links are
 * served by a different build, so the dist link check cannot resolve them.
 * @param {string} path
 * @param {string} base
 * @param {VersionEntry[]} manifest
 */
export function isCrossVersionRoot(path, base, manifest) {
	return path !== base && manifest.some((entry) => entry.path === path);
}

/**
 * Sätteri hast plugin: rebase <a href> and MDX href/link attributes from
 * /atlas/... to the build base. Mutations go through the visitor context.
 * @param {string} base
 */
export function rebaseLinksHastPlugin(base) {
	/** @param {any} node @param {any} ctx */
	const visitJsx = (node, ctx) => {
		if (!Array.isArray(node.attributes)) return;
		for (const attr of node.attributes) {
			if ((attr.name !== 'href' && attr.name !== 'link') || typeof attr.value !== 'string') continue;
			const value = rebaseHref(attr.value, base);
			// For MDX JSX nodes, setProperty(name, value) sets that attribute.
			if (value !== attr.value) ctx.setProperty(node, attr.name, value);
		}
	};
	return {
		name: 'atlas-rebase-links',
		element: {
			filter: ['a'],
			visit(/** @type {any} */ node, /** @type {any} */ ctx) {
				const href = node.properties?.href;
				if (typeof href !== 'string') return;
				const rebased = rebaseHref(href, base);
				if (rebased !== href) ctx.setProperty(node, 'href', rebased);
			},
		},
		mdxJsxFlowElement: { filter: [], visit: visitJsx },
		mdxJsxTextElement: { filter: [], visit: visitJsx },
	};
}

/**
 * Astro integration that registers the rebase plugin on the Markdown processor.
 * List it before Starlight so links are rebased before they are validated.
 * @param {string} base
 */
export function rebaseLinksIntegration(base) {
	return {
		name: 'atlas-rebase-links',
		hooks: {
			'astro:config:setup': (/** @type {{ config: any }} */ { config }) => {
				if (base === SITE_ROOT) return;
				const processor = config.markdown.processor;
				if (processor?.name !== 'satteri' || !Array.isArray(processor.options?.hastPlugins)) {
					throw new Error('atlas-rebase-links needs the Sätteri Markdown processor');
				}
				processor.options.hastPlugins.unshift(rebaseLinksHastPlugin(base));
			},
		},
	};
}
