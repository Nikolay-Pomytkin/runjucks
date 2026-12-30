import assert from 'node:assert/strict'
import test from 'node:test'
import { installJinjaCompat } from '../install-jinja-compat.js'

test('installJinjaCompat returns an uninstall function', () => {
  const uninstall = installJinjaCompat()
  assert.equal(typeof uninstall, 'function')
  uninstall()
})
