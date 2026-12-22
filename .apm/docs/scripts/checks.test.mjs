import assert from 'node:assert/strict';
import { test } from 'node:test';
import { resolveUrl } from './check-links.mjs';
import { scan } from './check-sanitise.mjs';

test('relative and anchored links resolve against the page URL', () => {
	assert.deepEqual(resolveUrl('../cli/compile/#exit-codes', '/atlas/reference/diagnostics/'), {
		path: '/atlas/reference/cli/compile/',
		hash: 'exit-codes',
	});
	assert.deepEqual(resolveUrl('#top', '/atlas/'), { path: '/atlas/', hash: 'top' });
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
