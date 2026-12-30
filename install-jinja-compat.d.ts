/**
 * Enable Jinja constants (True, False, None) for Runjucks rendering.
 * Array slice syntax works without calling this function (unlike stock Nunjucks).
 * Returns an idempotent function that disables this installation.
 */
export function installJinjaCompat(): () => void
