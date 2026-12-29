#!/usr/bin/env node
// Validates public/versions.json, the manifest behind the version switcher.
// Exits 0 when valid, 1 otherwise.
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { DEFAULTS, validateManifest } from '../src/lib/versioning.mjs';
import { SITE_DIR } from './lib.mjs';
import { assertRealDir } from './real-dir.mjs';

export const MANIFEST_FILE = join(SITE_DIR, 'public', 'versions.json');

/** @returns {import('../src/lib/versioning.mjs').VersionEntry[]} */
export function readManifest(file = MANIFEST_FILE) {
	const path = resolve(file);
	assertRealDir(dirname(path));
	return JSON.parse(readFileSync(path, 'utf8'));
}

/** Manifest problems, plus a check that the latest entry matches the default DOCS_VERSION. */
export function checkManifest(manifest, defaultVersion = DEFAULTS.DOCS_VERSION) {
	const problems = validateManifest(manifest);
	if (problems.length) return problems;
	const latest = manifest.find((entry) => entry.latest);
	if (latest.version !== defaultVersion) {
		problems.push(`latest entry is ${latest.version} but astro.config.mjs defaults DOCS_VERSION to ${defaultVersion}`);
	}
	return problems;
}

function main() {
	const problems = checkManifest(readManifest());
	if (problems.length) {
		console.error(`check-versions: ${problems.length} problem(s) in public/versions.json`);
		for (const p of problems) console.error(`  ${p}`);
		process.exit(1);
	}
	console.log('check-versions: ok');
}

if (import.meta.url === `file://${process.argv[1]}`) main();
