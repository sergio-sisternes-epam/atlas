// Navigation behind the version switcher (components/VersionSwitcher.astro).
// Dependency-free so the scripts tests can drive it with a fake fetch.

/**
 * @typedef {{ ok: boolean }} ProbeResponse
 * @typedef {(url: string, init: { method: 'HEAD', signal: AbortSignal }) => Promise<ProbeResponse>} Probe
 * @typedef {{ fetch: Probe, navigate: (url: string) => void, location: { pathname: string, hash: string } }} SwitchEnv
 */

/**
 * Returns `switchTo(target, base)`, which opens the current page in the target
 * version when it exists there (HEAD probe), else that version's home. Each
 * call supersedes the previous one: its probe is aborted and a late answer
 * never navigates, so only the reader's last choice wins.
 * @param {SwitchEnv} env
 */
export function createVersionSwitch({ fetch, navigate, location }) {
	/** @type {AbortController | null} */
	let pending = null;
	/** @param {string} target @param {string} base */
	return async function switchTo(target, base) {
		pending?.abort();
		const controller = new AbortController();
		pending = controller;
		const { signal } = controller;
		const inner = location.pathname.startsWith(base) ? location.pathname.slice(base.length) : '';
		if (inner) {
			const candidate = target + inner;
			try {
				const res = await fetch(candidate, { method: 'HEAD', signal });
				if (signal.aborted) return;
				if (res.ok) {
					navigate(candidate + location.hash);
					return;
				}
			} catch {
				// Superseded (aborted) or offline; the version home below covers the latter.
			}
		}
		if (!signal.aborted) navigate(target);
	};
}
