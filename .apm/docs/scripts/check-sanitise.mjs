#!/usr/bin/env node
// Sanitiser: no real IPs, credentials, secret-store references, personal
// e-mail addresses or home-directory paths in the site sources or output.
// Usage: node scripts/check-sanitise.mjs [--source] [--dist]   (default: both)
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { DIST_DIR, SITE_DIR, TEXT_EXT, lineOf, rel, requireDist, walk } from './lib.mjs';

export const RULES = [
	{ id: 'ipv4', re: /(?<![\w.])(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(?![\w.])/g },
	{ id: 'github-token', re: /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b|\bgithub_pat_[A-Za-z0-9_]{20,}/g },
	{ id: 'aws-key', re: /\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g },
	{ id: 'slack-token', re: /\bxox[abprs]-[A-Za-z0-9-]{10,}/g },
	{ id: 'openai-style-key', re: /\bsk-(?:(?:proj|svcacct)-[A-Za-z0-9_-]{20,}|[A-Za-z0-9]{20,}\b)/g },
	{ id: 'private-key', re: /-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----/g },
	{ id: 'secret-store-ref', re: /\bop:\/\/[^\s"'<>]+/g },
	{ id: 'home-path', re: /(?:\/home\/|\/Users\/)[A-Za-z0-9._-]+\//g },
	{
		id: 'email',
		// A sentence-ending full stop is fine, but a longer label or another domain label is not.
		re: /(?<![A-Za-z0-9._%+-])(?!git@)[A-Za-z0-9._%+-]+@(?!(?:example\.(?:com|org|net|invalid)|users\.noreply\.github\.com)(?!\.?[\w-]))[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}/g,
	},
];

/** Findings for one text: [{ id, index, match }]. */
export function scan(text) {
	const hits = [];
	for (const rule of RULES) {
		rule.re.lastIndex = 0;
		for (const m of text.matchAll(rule.re)) hits.push({ id: rule.id, index: m.index, match: m[0] });
	}
	return hits;
}

function files(mode) {
	if (mode === 'dist') {
		requireDist();
		// Generated pages, llms.txt and sitemaps only; vendored bundles (Pagefind, Astro JS) are third-party code.
		return walk(DIST_DIR, new Set(['pagefind', '_astro'])).filter((f) => /\.(html|txt|xml)$/.test(f));
	}
	return [...walk(join(SITE_DIR, 'src')), ...walk(join(SITE_DIR, 'public')), join(SITE_DIR, 'astro.config.mjs')].filter(
		(f) => TEXT_EXT.test(f),
	);
}

function main() {
	const args = new Set(process.argv.slice(2));
	const modes = args.has('--source') || args.has('--dist') ? [...args].map((a) => a.replace(/^--/, '')) : ['source', 'dist'];
	const findings = [];
	let scanned = 0;
	for (const mode of modes) {
		for (const file of files(mode)) {
			const raw = readFileSync(file, 'utf8');
			// Inline SVG path data is geometry, not content.
			const text = file.endsWith('.html') ? raw.replace(/<svg\b[\s\S]*?<\/svg>/g, (m) => m.replace(/[^\n]/g, ' ')) : raw;
			scanned += 1;
			for (const hit of scan(text)) findings.push(`${rel(file)}:${lineOf(text, hit.index)}: [${hit.id}] ${hit.match.slice(0, 12)}...`);
		}
	}
	if (findings.length) {
		console.error(`check-sanitise: ${findings.length} finding(s)`);
		for (const f of findings) console.error(`  ${f}`);
		process.exit(1);
	}
	console.log(`check-sanitise: ok (${scanned} files, modes: ${modes.join(', ')})`);
}

if (import.meta.url === `file://${process.argv[1]}`) main();
