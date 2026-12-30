import assert from 'node:assert/strict'
import test from 'node:test'
import nunjucks from 'nunjucks'
import runjucks from '../api.js'

const callback = (fn) => new Promise((resolve, reject) => {
  const timer = setTimeout(() => reject(new Error('callback timed out')), 3000)
  fn((err, value) => {
    clearTimeout(timer)
    if (err) reject(err)
    else resolve(value)
  })
})

test('object-style extensions retain their receiver in sync and worker rendering', async () => {
  const n = new nunjucks.Environment(null)
  class Extension {
    constructor() {
      this.tags = ['foo']
      this.value = 'OK'
      this.count = 0
    }
    parse(parser, nodes) {
      const tok = parser.nextToken()
      const args = parser.parseSignature(null, true)
      parser.advanceAfterBlockEnd(tok.value)
      return new nodes.CallExtension(this, 'run', args)
    }
    run() {
      this.count++
      return this.value + this.count
    }
    process() {
      return this.run()
    }
  }
  const ne = new Extension()
  n.addExtension('e', ne)
  const src = '{% foo %}|{% foo %}'
  const expected = n.renderString(src)
  assert.equal(expected, 'OK1|OK2')

  for (const worker of [false, true]) {
    const r = new runjucks.Environment(null)
    const ext = new Extension()
    r.addExtension('e', ext)
    assert.equal(r.getExtension('e'), ext)
    if (!worker) {
      assert.equal(r.renderString(src), expected)
    } else {
      r.addFilter('later', (v, cb) => cb(null, v), true)
      assert.equal(await callback((cb) => r.renderString(src, {}, cb)), expected)
    }
    assert.equal(ext.count, 2)
  }
})
