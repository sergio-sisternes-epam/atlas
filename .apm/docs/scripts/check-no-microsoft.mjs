#!/usr/bin/env node
// No links to Microsoft-owned or Microsoft-branded domains, matching the rule
// of the earlier Atlas docs work. Plain font names such as "Segoe UI" are not
// links and are allowed.
// Usage: node scripts/check-no-microsoft.mjs [--source] [--dist]   (default: both)
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { DIST_DIR, SITE_DIR, TEXT_EXT, lineOf, rel, requireDist, walk } from './lib.mjs';

const DOMAINS = [
	'microsoft.com',
	'aka.ms',
	'azure.com',
	'windows.net',
	'azurewebsites.net',
	'azureedge.net',
	'visualstudio.com',
	'msdn.com',
	'live.com',
	'office.com',
	'outlook.com',
];
const esc = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const HOST_RE = new RegExp(`(?<![a-z0-9-])(?:[a-z0-9-]+\\.)*(?:${DOMAINS.map(esc).join('|')})(?![a-z0-9-])`, 'gi');
const ORG_RE = /github\.com\/(?:microsoft|azure)(?:[/"'\s)>#?]|$)/gi;

function files(mode) {
	if (mode === 'dist') {
		requireDist();
		return walk(DIST_DIR, new Set()).filter((f) => /\.(html|css|xml|txt)$/.test(f));
	}
	return [...walk(join(SITE_DIR, 'src')), ...walk(join(SITE_DIR, 'public')), join(SITE_DIR, 'astro.config.mjs')].filter(
		(f) => TEXT_EXT.test(f),
	);
}

const args = new Set(process.argv.slice(2));
const modes = args.has('--source') || args.has('--dist') ? [...args].map((a) => a.replace(/^--/, '')) : ['source', 'dist'];
const findings = [];
let scanned = 0;
for (const mode of modes) {
	for (const file of files(mode)) {
		const text = readFileSync(file, 'utf8');
		scanned += 1;
		for (const re of [HOST_RE, ORG_RE]) {
			re.lastIndex = 0;
			for (const m of text.matchAll(re)) findings.push(`${rel(file)}:${lineOf(text, m.index)}: ${m[0]}`);
		}
	}
}
if (findings.length) {
	console.error(`check-no-microsoft: ${findings.length} finding(s)`);
	for (const f of findings) console.error(`  ${f}`);
	process.exit(1);
}
console.log(`check-no-microsoft: ok (${scanned} files, modes: ${modes.join(', ')})`);
