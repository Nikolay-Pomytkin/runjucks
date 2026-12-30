'use strict'

let activeInstallations = 0

/**
 * Enable Nunjucks-compatible Jinja constants (True, False and None).
 * Array slice syntax is supported by Runjucks even without calling this function.
 *
 * Like Nunjucks, this affects rendering globally and returns a function that
 * disables this installation. Context values and registered globals take precedence.
 *
 * @returns {() => void}
 */
function installJinjaCompat() {
  const native = require('./index.js')
  if (activeInstallations === 0) native.__setJinjaCompat(true)
  activeInstallations++
  let installed = true

  return function uninstall() {
    if (!installed) return
    installed = false
    activeInstallations--
    if (activeInstallations === 0) native.__setJinjaCompat(false)
  }
}

module.exports = { installJinjaCompat }
