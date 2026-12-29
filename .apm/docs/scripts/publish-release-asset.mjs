#!/usr/bin/env node
// Attach a verified docs-site.tar.gz (+ .sha256) to a published GitHub Release.
//
//   node scripts/publish-release-asset.mjs --repo OWNER/REPO --tag vX.Y.Z --commit SHA --dir DIR
//        [--replace true|false] [--wait-minutes N]
//
// Write-once by policy:
//   - waits (bounded) for the release to exist and be published (release.yml
//     creates it after its own validation, so a tag push can arrive first);
//   - skips prereleases (they are never published as docs);
//   - when both assets already exist, downloads and verifies them and does
//     nothing, unless --replace true (the explicit rebuild path) is given;
//   - a half-present pair or an invalid existing asset fails unless --replace;
//   - a concurrent uploader winning the race is accepted after verification.
// Writes uploaded=true|false and publishable=true|false to $GITHUB_OUTPUT when it is set.
import { execFileSync } from 'node:child_process';
import { appendFileSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { ARCHIVE_NAME, CHECKSUM_NAME, need, parseArgs, verifyArchive } from './docs-archive.mjs';

/** @typedef {(args: string[]) => string} Gh */

/** @type {Gh} */
const realGh = (args) => execFileSync('gh', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** @param {unknown} error */
function stderrOf(error) {
	const e = /** @type {{ stderr?: string | Buffer, message?: string }} */ (error);
	return String(e.stderr ?? e.message ?? error);
}

/** Verify DIR/docs-site.tar.gz against DIR/docs-site.tar.gz.sha256 and the expected tag and commit. */
function verifyDir(dir, tag, commit) {
	verifyArchive({
		archive: readFileSync(join(dir, ARCHIVE_NAME)),
		checksumText: readFileSync(join(dir, CHECKSUM_NAME), 'utf8'),
		tag,
		commit,
	});
}

/**
 * @param {{ repo: string, tag: string, commit: string, dir: string, replace?: boolean, waitMs?: number,
 *   pollMs?: number, gh?: Gh, log?: (line: string) => void, wait?: (ms: number) => Promise<unknown> }} options
 * @returns {Promise<{ uploaded: boolean, reason: string }>}
 */
export async function publishReleaseAsset({
	repo, tag, commit, dir, replace = false, waitMs = 20 * 60_000, pollMs = 30_000, gh = realGh, log = console.log, wait = sleep,
}) {
	verifyDir(dir, tag, commit);
	const deadline = Date.now() + waitMs;
	/** @type {{ isDraft: boolean, isPrerelease: boolean, assets: { name: string }[] }} */
	let release;
	for (;;) {
		try {
			release = JSON.parse(gh(['release', 'view', tag, '--repo', repo, '--json', 'isDraft,isPrerelease,assets']));
			if (release.isDraft !== true && release.isDraft !== false) throw new Error(`cannot read the draft state of ${tag}`);
			if (!release.isDraft) break;
			log(`release ${tag} is still a draft; waiting`);
		} catch (error) {
			if (!/release not found/i.test(stderrOf(error))) throw error;
			log(`release ${tag} does not exist yet; waiting`);
		}
		if (Date.now() + pollMs > deadline) {
			throw new Error(`release ${tag} was not published within ${Math.round(waitMs / 60_000)} minutes`);
		}
		await wait(pollMs);
	}
	if (release.isPrerelease) {
		log(`::notice title=Prerelease not packaged::${tag} is a prerelease; docs are published from stable releases only.`);
		return { uploaded: false, reason: 'prerelease' };
	}
	const names = new Set(release.assets.map((a) => a.name));
	const present = [ARCHIVE_NAME, CHECKSUM_NAME].filter((n) => names.has(n));
	const files = [join(dir, ARCHIVE_NAME), join(dir, CHECKSUM_NAME)];

	/** Download and verify the assets already on the release; returns a problem or ''. */
	const checkExisting = () => {
		const tmp = mkdtempSync(join(tmpdir(), 'atlas-docs-existing-'));
		try {
			gh(['release', 'download', tag, '--repo', repo, '--pattern', ARCHIVE_NAME, '--pattern', CHECKSUM_NAME, '--dir', tmp]);
			verifyDir(tmp, tag, commit);
			return '';
		} catch (error) {
			return stderrOf(error).trim();
		} finally {
			rmSync(tmp, { recursive: true, force: true });
		}
	};

	if (present.length > 0 && !replace) {
		if (present.length === 1) {
			throw new Error(`${tag} has only ${present[0]}; re-run with replace to repair the pair`);
		}
		const problem = checkExisting();
		if (problem) throw new Error(`existing ${ARCHIVE_NAME} on ${tag} is invalid (${problem}); re-run with replace`);
		log(`::notice title=Docs asset already present::${tag} already has a verified ${ARCHIVE_NAME}; left unchanged.`);
		return { uploaded: false, reason: 'exists' };
	}
	if (replace && present.length > 0) {
		gh(['release', 'upload', tag, '--repo', repo, '--clobber', ...files]);
		log(`replaced ${ARCHIVE_NAME} on ${tag}`);
		return { uploaded: true, reason: 'replaced' };
	}
	try {
		gh(['release', 'upload', tag, '--repo', repo, ...files]);
	} catch (error) {
		// Another run may have uploaded first; accept it only if it verifies.
		const problem = checkExisting();
		if (problem) throw new Error(`upload to ${tag} failed: ${stderrOf(error).trim()}`);
		log(`::notice title=Docs asset uploaded concurrently::${tag} received a verified ${ARCHIVE_NAME} from another run.`);
		return { uploaded: false, reason: 'exists' };
	}
	log(`uploaded ${ARCHIVE_NAME} and ${CHECKSUM_NAME} to ${tag}`);
	return { uploaded: true, reason: 'uploaded' };
}

async function main() {
	const args = parseArgs(process.argv.slice(2));
	need(args, ['repo', 'tag', 'commit', 'dir']);
	if (args.replace !== undefined && args.replace !== 'true' && args.replace !== 'false') {
		throw new Error('--replace must be true or false');
	}
	const minutes = Number(args['wait-minutes'] ?? 20);
	if (!Number.isFinite(minutes) || minutes < 0 || minutes > 60) throw new Error('--wait-minutes must be 0..60');
	const result = await publishReleaseAsset({
		repo: args.repo,
		tag: args.tag,
		commit: args.commit,
		dir: args.dir,
		replace: args.replace === 'true',
		waitMs: minutes * 60_000,
	});
	if (process.env.GITHUB_OUTPUT) {
		// publishable: the release now carries a verified asset (uploaded or already present).
		const publishable = result.reason !== 'prerelease';
		appendFileSync(process.env.GITHUB_OUTPUT, `uploaded=${result.uploaded}\npublishable=${publishable}\n`);
	}
}

if (import.meta.url === `file://${process.argv[1]}`) {
	main().catch((error) => {
		console.error(`publish-release-asset: ${stderrOf(error)}`);
		process.exit(1);
	});
}
