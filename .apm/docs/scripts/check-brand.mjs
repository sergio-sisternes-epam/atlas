#!/usr/bin/env node
// Brand check (atlas-style 0.1.1, "Quiet void, clear signal"):
// 1. src/styles/atlas-tokens.css stays a byte-identical copy of the approved
//    atlas-style tokens.css snapshot (refresh the hash only from the brand tip).
// 2. No raw colours (hex, rgb, hsl) anywhere else in styles or components:
//    consume semantic --color-* roles only.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { SITE_DIR, lineOf, rel, walk } from './lib.mjs';

const TOKENS = join(SITE_DIR, 'src/styles/atlas-tokens.css');
const TOKENS_SHA256 = '18c866c28401e681bf370548279facc68611f4f7bf3c3074cdb833296a8b2d18';
const RAW_COLOUR = /#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|hsla)\s*\(/g;

const problems = [];
const digest = createHash('sha256').update(readFileSync(TOKENS)).digest('hex');
if (digest !== TOKENS_SHA256) {
	problems.push(`${rel(TOKENS)}: sha256 ${digest} does not match the approved atlas-style snapshot`);
}

const styled = walk(join(SITE_DIR, 'src')).filter((f) => /\.(css|astro)$/.test(f) && f !== TOKENS);
for (const file of styled) {
	const text = readFileSync(file, 'utf8');
	const css = file.endsWith('.astro') ? [...text.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)] : [{ 0: text, 1: text, index: 0 }];
	for (const block of css) {
		const offset = (block.index ?? 0) + (block[0].length - block[1].length);
		RAW_COLOUR.lastIndex = 0;
		for (const m of block[1].matchAll(RAW_COLOUR)) {
			problems.push(`${rel(file)}:${lineOf(text, offset + m.index)}: raw colour "${m[0]}"; use a --color-* token`);
		}
	}
}

if (problems.length) {
	console.error(`check-brand: ${problems.length} problem(s)`);
	for (const p of problems) console.error(`  ${p}`);
	process.exit(1);
}
console.log(`check-brand: ok (tokens locked, ${styled.length} styled files use tokens only)`);
