import { lstatSync } from 'node:fs';
import { resolve } from 'node:path';

/** Return the checked path, or null only when the directory is absent. @param {string} dir */
export function realDirIfPresent(dir) {
	if (!dir) throw new Error('directory path is required');
	// A trailing slash or "/." makes lstat follow a directory symlink. Resolve
	// lexically (not realpath) and use this same path for subsequent reads.
	const root = resolve(dir);
	const stat = lstatSync(root, { throwIfNoEntry: false });
	if (!stat) return null;
	if (stat.isSymbolicLink()) throw new Error(`${root} is a symlink; inputs must be real directories`);
	if (!stat.isDirectory()) throw new Error(`${root} is not a directory`);
	return root;
}

/** Require a real directory and return its normalized path. @param {string} dir */
export function assertRealDir(dir) {
	const root = realDirIfPresent(dir);
	if (!root) throw new Error(`${dir} does not exist`);
	return root;
}
