// A canvas-drawn editor (which is what GPUI in a browser would be) has no
// text area. It gets its text through a hidden field or, in Chromium,
// through EditContext. Does that path say more or less about where text
// came from?
//
//   node tests/editcontext.mjs
//
// Writes tests/results/editcontext.json.

import { writeFileSync } from 'node:fs'
import { chromium } from 'playwright'

const browser = await chromium.launch({ channel: 'chromium' })
const context = await browser.newContext()
await context.grantPermissions(['clipboard-read', 'clipboard-write'])
const page = await context.newPage()
await page.goto((process.env.PROBE_URL ?? 'http://localhost:4517/') + '?dom-only')
await page.evaluate(() => {
  const canvas = document.createElement('canvas')
  canvas.id = 'surface'
  canvas.tabIndex = 0
  canvas.style.cssText = 'position:fixed;top:0;left:0;width:300px;height:80px;z-index:99;background:#eee'
  document.body.append(canvas)
  const edit = new EditContext()
  canvas.editContext = edit
  window.__seen = []
  const note = (event, extra = {}) =>
    window.__seen.push({ type: event.type, isTrusted: event.isTrusted, ...extra })
  edit.addEventListener('textupdate', (e) =>
    note(e, { text: e.text, fields: Object.keys(Object.getPrototypeOf(e)).sort() }),
  )
  for (const type of ['keydown', 'beforeinput', 'input', 'paste', 'compositionstart']) {
    canvas.addEventListener(type, (e) =>
      note(e, { key: e.key, inputType: e.inputType, data: e.data }),
    )
  }
  canvas.focus()
})
await page.keyboard.type('hi', { delay: 30 })
await page.keyboard.insertText('dictated')
await page.evaluate(() => navigator.clipboard.writeText('pasted'))
await page.keyboard.press('ControlOrMeta+V')
await page.evaluate(() => document.execCommand('insertText', false, 'forged'))
await new Promise((done) => setTimeout(done, 300))
const seen = await page.evaluate(() => window.__seen)
for (const e of seen) console.log(JSON.stringify(e))
writeFileSync(new URL('./results/editcontext.json', import.meta.url), JSON.stringify(seen, null, 2))
await browser.close()
