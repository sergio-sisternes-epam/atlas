#!/usr/bin/env node
// Release docs archive: docs-site.tar.gz plus docs-site.tar.gz.sha256.
//
// Every stable release tag is rendered once, into two trees:
//   root/      DOCS_BASE=/atlas/      (served at /atlas/ while it is the newest release)
//   snapshot/  DOCS_BASE=/atlas/vX.Y/ (served at /atlas/vX.Y/ for as long as it is retained)
// plus metadata.json (format, tag, commit, version, bases). The assembler in
// docs.yml downloads, verifies and extracts these archives instead of
// rebuilding releases on every deploy.
//
// The archive is a plain ustar file written by this module. The reader accepts
// only what the writer produces (regular files and directories under the three
// top-level names) and rejects absolute paths, "..", symlinks, hardlinks,
// device files, duplicates and oversized content, so extraction never depends
// on the behaviour of a tar binary.
//
// CLI:
//   node scripts/docs-archive.mjs pack --root DIR --snapshot DIR --tag vX.Y.Z --commit SHA --out DIR [--tooling-commit SHA]
//   node scripts/docs-archive.mjs verify --dir DIR --tag vX.Y.Z --commit SHA
//   node scripts/docs-archive.mjs extract --dir DIR --tag vX.Y.Z --commit SHA --dest DIR
import { createHash } from 'node:crypto';
import { closeSync, fstatSync, lstatSync, mkdirSync, openSync, readFileSync, readSync, readdirSync, writeFileSync } from 'node:fs';
import { join, resolve, sep } from 'node:path';
import { gunzipSync, gzipSync } from 'node:zlib';
import { SITE_ROOT, tagMinor, versionPath } from '../src/lib/versioning.mjs';

export const ARCHIVE_NAME = 'docs-site.tar.gz';
export const CHECKSUM_NAME = `${ARCHIVE_NAME}.sha256`;
export const FORMAT = 1;
const MiB = 1024 * 1024;
export const LIMITS = Object.freeze({
	compressed: 256 * MiB,
	total: 768 * MiB,
	file: 64 * MiB,
	entries: 40000,
});
const TOP_LEVEL = new Set(['root', 'snapshot']);
const SHA_RE = /^[0-9a-f]{40}$/;
const BLOCK = 512;
// One "<sha256>  docs-site.tar.gz" line is 82 bytes.
const CHECKSUM_MAX = 1024;

// ---------------------------------------------------------------- writing

/** @param {Buffer} header @param {number} offset @param {number} length @param {number} value */
function writeOctal(header, offset, length, value) {
	const text = value.toString(8).padStart(length - 1, '0');
	if (text.length > length - 1) throw new Error(`value ${value} does not fit a ${length}-byte tar field`);
	header.write(`${text}\0`, offset, length, 'ascii');
}

/** Split a path into ustar prefix and name fields. @param {string} path */
function splitName(path) {
	if (Buffer.byteLength(path) <= 100) return { prefix: '', name: path };
	for (let i = path.lastIndexOf('/'); i > 0; i = path.lastIndexOf('/', i - 1)) {
		const prefix = path.slice(0, i);
		const name = path.slice(i + 1);
		if (Buffer.byteLength(prefix) <= 155 && Buffer.byteLength(name) <= 100 && name !== '') return { prefix, name };
	}
	throw new Error(`path too long for ustar: ${path}`);
}

/**
 * One ustar header block. Exported so tests can craft hostile archives.
 * @param {{ path: string, type?: string, size?: number, mode?: number, linkname?: string }} entry
 */
export function tarHeader({ path, type = '0', size = 0, mode = type === '5' ? 0o755 : 0o644, linkname = '' }) {
	const header = Buffer.alloc(BLOCK);
	const { prefix, name } = splitName(path);
	header.write(name, 0, 100, 'utf8');
	writeOctal(header, 100, 8, mode);
	writeOctal(header, 108, 8, 0);
	writeOctal(header, 116, 8, 0);
	writeOctal(header, 124, 12, size);
	writeOctal(header, 136, 12, 0);
	header.fill(' ', 148, 156);
	header.write(type, 156, 1, 'ascii');
	header.write(linkname, 157, 100, 'utf8');
	header.write('ustar\0', 257, 6, 'ascii');
	header.write('00', 263, 2, 'ascii');
	header.write(prefix, 345, 155, 'utf8');
	let sum = 0;
	for (const byte of header) sum += byte;
	header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 8, 'ascii');
	return header;
}

/** @param {Buffer} data */
function padding(data) {
	const rest = data.length % BLOCK;
	return rest === 0 ? Buffer.alloc(0) : Buffer.alloc(BLOCK - rest);
}

/**
 * Raw tar stream from entries (no validation). Exported for tests.
 * @param {{ path: string, type?: string, data?: Buffer, linkname?: string }[]} entries
 */
export function tarBuffer(entries) {
	const parts = [];
	for (const entry of entries) {
		const data = entry.data ?? Buffer.alloc(0);
		parts.push(tarHeader({ path: entry.path, type: entry.type, size: data.length, linkname: entry.linkname }), data, padding(data));
	}
	parts.push(Buffer.alloc(BLOCK * 2));
	return Buffer.concat(parts);
}

/**
 * Throw unless `dir` is itself a directory. Uses lstat, so a symlink to a
 * directory is refused instead of followed: reading, packing, copying or
 * rewriting through it would act on whatever the link points at.
 * @param {string} dir
 */
export function assertRealDir(dir) {
	let stat;
	try {
		stat = lstatSync(dir);
	} catch (error) {
		if (/** @type {NodeJS.ErrnoException} */ (error).code === 'ENOENT') throw new Error(`${dir} does not exist`);
		throw error;
	}
	if (stat.isSymbolicLink()) throw new Error(`${dir} is a symlink; inputs must be real directories`);
	if (!stat.isDirectory()) throw new Error(`${dir} is not a directory`);
}

/**
 * Regular files and directories under `dir`, as sorted archive entries below
 * `prefix`. Symlinks and special files fail the pack; `dir` itself must be a
 * real directory (see packArchive).
 * @param {string} dir @param {string} prefix
 */
function collect(dir, prefix) {
	/** @type {{ path: string, type: string, data?: Buffer }[]} */
	const out = [{ path: `${prefix}/`, type: '5' }];
	const names = readdirSync(dir).sort();
	for (const name of names) {
		const full = join(dir, name);
		const stat = lstatSync(full);
		const path = `${prefix}/${name}`;
		if (stat.isSymbolicLink()) throw new Error(`refusing to pack symlink ${full}`);
		if (stat.isDirectory()) out.push(...collect(full, path));
		else if (stat.isFile()) out.push({ path, type: '0', data: readFileSync(full) });
		else throw new Error(`refusing to pack special file ${full}`);
	}
	return out;
}

/**
 * Deterministic gzip'd archive of two builds and their metadata. Both build
 * roots must be real directories, so a symlinked root cannot pull unrelated
 * files into the archive.
 * @param {{ rootDir: string, snapshotDir: string, metadata: Record<string, unknown> }} input
 */
export function packArchive({ rootDir, snapshotDir, metadata }) {
	const problems = validateMetadata(metadata);
	if (problems.length) throw new Error(`invalid metadata: ${problems.join('; ')}`);
	assertRealDir(rootDir);
	assertRealDir(snapshotDir);
	const entries = [
		{ path: 'metadata.json', type: '0', data: Buffer.from(`${JSON.stringify(metadata, null, 2)}\n`) },
		...collect(rootDir, 'root'),
		...collect(snapshotDir, 'snapshot'),
	];
	const archive = gzipSync(tarBuffer(entries), { level: 9 });
	// Read it back with the same checks the assembler applies.
	readArchive(archive);
	return archive;
}

// ---------------------------------------------------------------- reading

/** @param {Buffer} buf @param {number} offset @param {number} length */
function field(buf, offset, length) {
	const raw = buf.subarray(offset, offset + length);
	const end = raw.indexOf(0);
	return raw.subarray(0, end === -1 ? length : end).toString('utf8');
}

/** @param {Buffer} buf @param {number} offset @param {number} length */
function octal(buf, offset, length) {
	const text = field(buf, offset, length).trim();
	if (!/^[0-7]+$/.test(text)) throw new Error(`invalid octal field "${text}"`);
	return Number.parseInt(text, 8);
}

/**
 * Problems with an archive member path (empty when safe).
 * @param {string} path
 */
export function pathProblem(path) {
	if (path === '') return 'empty path';
	if (path.includes('\0') || path.includes('\\')) return 'NUL or backslash in path';
	if (path.startsWith('/') || /^[A-Za-z]:/.test(path)) return 'absolute path';
	const segments = path.split('/');
	if (segments.some((s) => s === '' || s === '.' || s === '..')) return 'empty, "." or ".." segment';
	if (path !== 'metadata.json' && !TOP_LEVEL.has(segments[0])) return 'outside metadata.json, root/ and snapshot/';
	return '';
}

/**
 * Parse and check a docs archive. Throws on the first problem.
 * @param {Buffer} archive gzip'd tar
 * @param {typeof LIMITS} [limits]
 * @returns {{ metadata: Record<string, any>, files: Map<string, Buffer>, dirs: Set<string> }}
 */
export function readArchive(archive, limits = LIMITS) {
	if (archive.length > limits.compressed) throw new Error(`archive is ${archive.length} bytes; limit ${limits.compressed}`);
	let tar;
	try {
		tar = gunzipSync(archive, { maxOutputLength: limits.total + limits.entries * BLOCK * 2 });
	} catch (error) {
		throw new Error(`cannot decompress archive: ${/** @type {Error} */ (error).message}`);
	}
	/** @type {Map<string, Buffer>} */
	const files = new Map();
	const dirs = new Set();
	let total = 0;
	let count = 0;
	let offset = 0;
	let ended = false;
	while (offset + BLOCK <= tar.length) {
		const header = tar.subarray(offset, offset + BLOCK);
		if (header.every((b) => b === 0)) {
			ended = true;
			break;
		}
		const stored = octal(header, 148, 8);
		let sum = 0;
		for (let i = 0; i < BLOCK; i += 1) sum += i >= 148 && i < 156 ? 32 : header[i];
		if (sum !== stored) throw new Error(`bad header checksum at offset ${offset}`);
		if (field(header, 257, 6) !== 'ustar') throw new Error(`not a ustar header at offset ${offset}`);
		const type = String.fromCharCode(header[156] || 48);
		const prefix = field(header, 345, 155);
		let path = prefix ? `${prefix}/${field(header, 0, 100)}` : field(header, 0, 100);
		const size = octal(header, 124, 12);
		offset += BLOCK;
		count += 1;
		if (count > limits.entries) throw new Error(`more than ${limits.entries} entries`);
		if (type === '5') path = path.replace(/\/$/, '');
		const problem = pathProblem(path);
		if (problem) throw new Error(`unsafe path "${path}": ${problem}`);
		if (type === '1' || type === '2') throw new Error(`link entry "${path}" is not allowed`);
		if (type !== '0' && type !== '5') throw new Error(`entry "${path}" has unsupported type "${type}"`);
		if (files.has(path) || dirs.has(path)) throw new Error(`duplicate entry "${path}"`);
		if (type === '5') {
			if (size !== 0) throw new Error(`directory "${path}" has a size`);
			dirs.add(path);
			continue;
		}
		if (path === 'root' || path === 'snapshot') throw new Error(`"${path}" must be a directory`);
		if (size > limits.file) throw new Error(`"${path}" is ${size} bytes; limit ${limits.file}`);
		total += size;
		if (total > limits.total) throw new Error(`archive content exceeds ${limits.total} bytes`);
		if (offset + size > tar.length) throw new Error(`"${path}" is truncated`);
		files.set(path, Buffer.from(tar.subarray(offset, offset + size)));
		offset += Math.ceil(size / BLOCK) * BLOCK;
	}
	if (!ended) throw new Error('archive has no end-of-archive marker');
	// A file may not also be a parent directory of another entry.
	for (const path of [...files.keys(), ...dirs]) {
		const segments = path.split('/');
		for (let i = 1; i < segments.length; i += 1) {
			const parent = segments.slice(0, i).join('/');
			if (files.has(parent)) throw new Error(`"${parent}" is both a file and a directory`);
		}
	}
	const meta = files.get('metadata.json');
	if (!meta) throw new Error('metadata.json is missing');
	let metadata;
	try {
		metadata = JSON.parse(meta.toString('utf8'));
	} catch {
		throw new Error('metadata.json is not valid JSON');
	}
	for (const required of ['root/index.html', 'snapshot/index.html']) {
		if (!files.has(required)) throw new Error(`${required} is missing`);
	}
	return { metadata, files, dirs };
}

/**
 * Problems with archive metadata, optionally against the expected tag and commit.
 * @param {any} metadata
 * @param {{ tag?: string, commit?: string }} [expect]
 */
export function validateMetadata(metadata, expect = {}) {
	if (typeof metadata !== 'object' || metadata === null) return ['metadata must be an object'];
	const problems = [];
	if (metadata.format !== FORMAT) problems.push(`format must be ${FORMAT}`);
	const version = typeof metadata.tag === 'string' ? tagMinor(metadata.tag) : null;
	if (!version) problems.push('tag must be a stable release tag such as v0.15.0');
	if (typeof metadata.commit !== 'string' || !SHA_RE.test(metadata.commit)) problems.push('commit must be a 40-character SHA');
	if (version && metadata.version !== version) problems.push(`version must be ${version}`);
	if (metadata.bases?.root !== SITE_ROOT) problems.push(`bases.root must be ${SITE_ROOT}`);
	if (version && metadata.bases?.snapshot !== versionPath(version)) problems.push(`bases.snapshot must be ${versionPath(version)}`);
	if (expect.tag !== undefined && metadata.tag !== expect.tag) problems.push(`tag is ${metadata.tag}, expected ${expect.tag}`);
	if (expect.commit !== undefined && metadata.commit !== expect.commit) {
		problems.push(`commit is ${metadata.commit}, expected ${expect.commit}`);
	}
	return problems;
}

/** sha256sum-compatible line for the archive. @param {Buffer} archive */
export function checksumLine(archive) {
	return `${createHash('sha256').update(archive).digest('hex')}  ${ARCHIVE_NAME}\n`;
}

/** Digest from a .sha256 file; throws unless it names docs-site.tar.gz. @param {string} text */
export function parseChecksum(text) {
	const m = /^([0-9a-f]{64}) [ *]([^\s/]+)\n?$/.exec(text);
	if (!m) throw new Error(`${CHECKSUM_NAME} must hold one "<sha256>  ${ARCHIVE_NAME}" line`);
	if (m[2] !== ARCHIVE_NAME) throw new Error(`${CHECKSUM_NAME} names ${m[2]}, expected ${ARCHIVE_NAME}`);
	return m[1];
}

/**
 * Verify checksum, structure and metadata. Returns the parsed archive.
 * @param {{ archive: Buffer, checksumText: string, tag: string, commit: string, limits?: typeof LIMITS }} input
 */
export function verifyArchive({ archive, checksumText, tag, commit, limits }) {
	const expected = parseChecksum(checksumText);
	const actual = createHash('sha256').update(archive).digest('hex');
	if (actual !== expected) throw new Error(`sha256 mismatch: ${CHECKSUM_NAME} says ${expected}, archive is ${actual}`);
	const parsed = readArchive(archive, limits);
	const problems = validateMetadata(parsed.metadata, { tag, commit });
	if (problems.length) throw new Error(`metadata.json: ${problems.join('; ')}`);
	return parsed;
}

/**
 * Read a regular file of at most `max` bytes. The size is checked on the open
 * descriptor before any buffer is allocated, and a file that grows while it is
 * read is refused. @param {string} path @param {number} max
 */
export function readBoundedFile(path, max) {
	const fd = openSync(path, 'r');
	try {
		const stat = fstatSync(fd);
		if (!stat.isFile()) throw new Error(`${path} is not a regular file`);
		if (stat.size > max) throw new Error(`${path} is ${stat.size} bytes; limit ${max}`);
		const data = Buffer.alloc(stat.size);
		let read = 0;
		while (read < data.length) {
			const n = readSync(fd, data, read, data.length - read, read);
			if (n === 0) break;
			read += n;
		}
		if (read !== stat.size || readSync(fd, Buffer.alloc(1), 0, 1, read) !== 0) {
			throw new Error(`${path} changed while it was read`);
		}
		return data;
	} finally {
		closeSync(fd);
	}
}

/**
 * Load DIR/docs-site.tar.gz and DIR/docs-site.tar.gz.sha256 within their size
 * limits, so an oversized download is refused before it is read or hashed.
 * DIR must be a real directory.
 * @param {string} dir @param {typeof LIMITS} [limits]
 */
export function loadArchiveDir(dir, limits = LIMITS) {
	assertRealDir(dir);
	return {
		archive: readBoundedFile(join(dir, ARCHIVE_NAME), limits.compressed),
		checksumText: readBoundedFile(join(dir, CHECKSUM_NAME), CHECKSUM_MAX).toString('utf8'),
	};
}

/**
 * Throw unless `dest` is absent or an empty real directory. Uses lstat, so a
 * symlink (even to an empty directory) is refused instead of followed.
 * @param {string} dest
 */
export function assertExtractDest(dest) {
	const root = resolve(dest);
	let stat;
	try {
		stat = lstatSync(root);
	} catch (error) {
		if (/** @type {NodeJS.ErrnoException} */ (error).code === 'ENOENT') return root;
		throw error;
	}
	if (stat.isSymbolicLink()) throw new Error(`${root} is a symlink; refusing to extract into it`);
	if (!stat.isDirectory()) throw new Error(`${root} is not a directory`);
	if (readdirSync(root).length > 0) throw new Error(`${root} is not empty`);
	return root;
}

/**
 * Write a verified archive into an empty or new directory. Only directories
 * and regular files are created, never over an existing path.
 * @param {{ files: Map<string, Buffer>, dirs: Set<string> }} parsed
 * @param {string} dest
 */
export function extractArchive({ files, dirs }, dest) {
	const root = assertExtractDest(dest);
	mkdirSync(root, { recursive: true });
	const inside = (/** @type {string} */ path) => {
		const target = resolve(root, ...path.split('/'));
		if (!target.startsWith(root + sep)) throw new Error(`"${path}" escapes ${root}`);
		return target;
	};
	for (const dir of [...dirs].sort()) mkdirSync(inside(dir), { recursive: true });
	for (const [path, data] of files) {
		const target = inside(path);
		mkdirSync(resolve(target, '..'), { recursive: true });
		writeFileSync(target, data, { flag: 'wx', mode: 0o644 });
	}
}

// ---------------------------------------------------------------- CLI

/** @param {string[]} argv */
export function parseArgs(argv) {
	/** @type {Record<string, string>} */
	const args = {};
	for (let i = 0; i < argv.length; i += 1) {
		const key = argv[i];
		if (!key.startsWith('--') || i + 1 >= argv.length) throw new Error(`unexpected argument ${key}`);
		args[key.slice(2)] = argv[(i += 1)];
	}
	return args;
}

/** @param {Record<string, string>} args @param {string[]} names */
export function need(args, names) {
	for (const name of names) if (!args[name]) throw new Error(`--${name} is required`);
}

function loadAndVerify(args) {
	need(args, ['dir', 'tag', 'commit']);
	return verifyArchive({ ...loadArchiveDir(args.dir), tag: args.tag, commit: args.commit });
}

function main() {
	const [command, ...rest] = process.argv.slice(2);
	const args = parseArgs(rest);
	if (command === 'pack') {
		need(args, ['root', 'snapshot', 'tag', 'commit', 'out']);
		const version = tagMinor(args.tag);
		if (!version) throw new Error(`${args.tag} is not a stable release tag`);
		const metadata = {
			format: FORMAT,
			tag: args.tag,
			commit: args.commit,
			version,
			bases: { root: SITE_ROOT, snapshot: versionPath(version) },
			...(args['tooling-commit'] ? { toolingCommit: args['tooling-commit'] } : {}),
		};
		const archive = packArchive({ rootDir: args.root, snapshotDir: args.snapshot, metadata });
		mkdirSync(args.out, { recursive: true });
		writeFileSync(join(args.out, ARCHIVE_NAME), archive);
		writeFileSync(join(args.out, CHECKSUM_NAME), checksumLine(archive));
		console.log(`docs-archive: packed ${args.tag} (${archive.length} bytes) into ${args.out}`);
	} else if (command === 'verify') {
		const { files } = loadAndVerify(args);
		console.log(`docs-archive: ${args.tag} verified (${files.size} files)`);
	} else if (command === 'extract') {
		need(args, ['dest']);
		// Refuse a bad destination before the archive is even read.
		assertExtractDest(args.dest);
		const parsed = loadAndVerify(args);
		extractArchive(parsed, args.dest);
		console.log(`docs-archive: ${args.tag} extracted ${parsed.files.size} files into ${args.dest}`);
	} else {
		throw new Error('usage: docs-archive.mjs pack|verify|extract --flags');
	}
}

if (import.meta.url === `file://${process.argv[1]}`) {
	try {
		main();
	} catch (error) {
		console.error(`docs-archive: ${/** @type {Error} */ (error).message}`);
		process.exit(1);
	}
}
