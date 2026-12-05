// What the DOM reports for each way text can get into the editor, in three
// browser engines. Nothing native is involved: this is the page on its own.
//
//   node tests/dom.mjs [chromium] [firefox] [webkit]
//
// Needs the dev server (pnpm dev). Writes tests/results/dom-<engine>.json.

import { execFileSync } from 'node:child_process'
import { mkdirSync, writeFileSync } from 'node:fs'
import { chromium, firefox, webkit } from 'playwright'

const PROBE = (process.env.PROBE_URL ?? 'http://localhost:4517/') + '?dom-only'
const ENGINES = { chromium, firefox, webkit }
const wanted = process.argv.slice(2).length ? process.argv.slice(2) : Object.keys(ENGINES)
const MOD = 'ControlOrMeta'

const sleep = (ms) => new Promise((done) => setTimeout(done, ms))

async function fresh(page) {
  await page.evaluate(() => window.__probe.clear())
  await page.focus('#editor')
}

/** Each scenario leaves text in the editor; `expect` is the trust it should carry. */
const SCENARIOS = [
  {
    name: 'automation types "hello" (driver key events)',
    expect: 'unverified',
    run: async (page) => page.keyboard.type('hello', { delay: 25 }),
  },
  {
    name: 'automation types, then Backspace and Enter',
    expect: 'unverified',
    run: async (page) => {
      await page.keyboard.type('abc', { delay: 25 })
      await page.keyboard.press('Backspace')
      await page.keyboard.press('Enter')
      await page.keyboard.type('d', { delay: 25 })
    },
  },
  {
    name: 'paste with the keyboard shortcut',
    expect: 'pasted',
    run: async (page) => {
      // Copy for real, from a field outside the editor.
      await page.evaluate(() => {
        const source = document.createElement('input')
        source.id = 'copy-source'
        source.value = 'from the clipboard'
        document.body.append(source)
        source.focus()
        source.select()
      })
      await page.keyboard.press(`${MOD}+C`)
      await page.focus('#editor')
      await page.keyboard.press(`${MOD}+V`)
      await page.evaluate(() => document.getElementById('copy-source').remove())
    },
  },
  {
    name: 'type "ab", paste between the two, type "c"',
    expect: 'mixed',
    run: async (page) => {
      await page.evaluate(() => {
        const source = document.createElement('input')
        source.id = 'copy-source'
        source.value = 'XY'
        document.body.append(source)
        source.focus()
        source.select()
      })
      await page.keyboard.press(`${MOD}+C`)
      await page.evaluate(() => document.getElementById('copy-source').remove())
      await page.focus('#editor')
      await page.keyboard.type('ab', { delay: 25 })
      await page.keyboard.press('ArrowLeft')
      await page.keyboard.press(`${MOD}+V`)
      await page.keyboard.press('ArrowRight')
      await page.keyboard.type('c', { delay: 25 })
    },
  },
  {
    name: 'drag text in and drop it',
    expect: 'no-key-event',
    run: async (page) => {
      await page.evaluate(() => {
        const source = document.createElement('p')
        source.id = 'drag-source'
        source.textContent = 'dropped'
        source.draggable = true
        source.style.cssText = 'position:fixed;top:4px;left:4px;font-size:24px;margin:0;z-index:9'
        source.addEventListener('dragstart', (event) => {
          event.dataTransfer.setData('text/plain', 'dropped')
        })
        document.body.append(source)
      })
      await page.dragAndDrop('#drag-source', '#editor')
      await page.evaluate(() => document.getElementById('drag-source').remove())
    },
  },
  {
    name: 'text inserted with no key event (driver insertText, as dictation or an emoji picker does)',
    expect: 'no-key-event',
    run: async (page) => page.keyboard.insertText('dictated'),
  },
  {
    name: 'input method composition',
    expect: 'no-key-event',
    only: ['chromium'],
    run: async (page) => {
      const cdp = await page.context().newCDPSession(page)
      await cdp.send('Input.imeSetComposition', { text: 'に', selectionStart: 1, selectionEnd: 1 })
      await cdp.send('Input.imeSetComposition', { text: 'にほ', selectionStart: 2, selectionEnd: 2 })
      await cdp.send('Input.insertText', { text: '日本' })
    },
  },
  ...[
    ['keyEvents', 'nothing'],
    ['inputEvents', 'nothing'],
    ['execCommand', 'no-key-event'],
    ['keyThenExecCommand', 'no-key-event'],
    ['assignValue', 'unattributed'],
    ['setterThenInput', 'unattributed'],
    ['setRangeText', 'unattributed'],
  ].map(([forgery, expect]) => ({
    name: `script: ${forgery}`,
    expect,
    run: async (page) => page.evaluate((name) => window.__probe.forge(name, 'forged'), forgery),
  })),
  {
    name: 'script swaps what a real key inserts (trusted "a", script inserts "Z")',
    expect: 'no-key-event',
    run: async (page) => {
      await page.evaluate(() => {
        const el = document.getElementById('editor')
        el.addEventListener(
          'keydown',
          (event) => {
            event.preventDefault()
            document.execCommand('insertText', false, 'Z')
          },
          { once: true },
        )
      })
      await page.keyboard.press('a')
    },
  },
]

function summarize(snapshot) {
  const trusts = [...new Set(snapshot.runs.map((r) => r.trust))]
  return {
    text: snapshot.text,
    runs: snapshot.runs.map((r) => `${r.trust}:${JSON.stringify(r.text)}`),
    trust: trusts.length === 0 ? 'nothing' : trusts.length === 1 ? trusts[0] : 'mixed',
    records: snapshot.records.map((r) => ({
      kind: r.kind,
      action: r.action,
      inputType: r.inputType,
      text: r.text,
      key: r.keyDown?.key ?? null,
      reasons: r.reasons,
    })),
    events: snapshot.log.map((e) => {
      const bits = [e.type, e.isTrusted ? 'trusted' : 'UNTRUSTED']
      if (e.key !== undefined) bits.push(`key=${JSON.stringify(e.key)} code=${e.code}`)
      if (e.inputType !== undefined) bits.push(`inputType=${e.inputType || '""'}`)
      if (e.data !== undefined) bits.push(`data=${JSON.stringify(e.data)}`)
      if (e.clipboardTypes) bits.push(`clipboard=[${e.clipboardTypes}]`)
      if (e.sourceCapabilities !== undefined) bits.push(`sourceCapabilities=${e.sourceCapabilities}`)
      return bits.join(' ')
    }),
  }
}

// The scenarios copy for real. Put the clipboard back afterwards.
let clipboard = null
try {
  clipboard = execFileSync('pbpaste', { encoding: 'buffer', maxBuffer: 64 << 20 })
} catch {}

mkdirSync(new URL('./results/', import.meta.url), { recursive: true })
let failures = 0
try {
  for (const engine of wanted) {
    const browser = await ENGINES[engine].launch(
      engine === 'chromium' ? { channel: 'chromium' } : {},
    )
    const context = await browser.newContext()
    if (engine === 'chromium') await context.grantPermissions(['clipboard-read', 'clipboard-write'])
    const page = await context.newPage()
    await page.goto(PROBE)
    await page.waitForFunction(() => window.__probe?.ready)
    const facts = await page.evaluate(() => window.__probe.survey())
    const out = { engine, version: browser.version(), survey: facts, scenarios: [] }
    console.log(`\n== ${engine} ${browser.version()}`)

    for (const scenario of SCENARIOS) {
      if (scenario.only && !scenario.only.includes(engine)) continue
      await fresh(page)
      let error = null
      try {
        await scenario.run(page)
      } catch (e) {
        error = String(e).split('\n')[0]
      }
      await sleep(450) // long enough for the capture to notice a silent change
      const result = summarize(await page.evaluate(() => window.__probe.snapshot()))
      const ok = !error && result.trust === scenario.expect
      if (!ok) failures++
      out.scenarios.push({ name: scenario.name, expect: scenario.expect, ok, error, ...result })
      console.log(
        `${ok ? 'ok  ' : 'FAIL'} ${scenario.name}\n       -> ${result.trust}  ${result.runs.join(' ') || '(no text)'}${error ? `\n       error: ${error}` : ''}`,
      )
    }
    writeFileSync(
      new URL(`./results/dom-${engine}.json`, import.meta.url),
      JSON.stringify(out, null, 2),
    )
    await browser.close()
  }
} finally {
  if (clipboard) {
    try {
      execFileSync('pbcopy', { input: clipboard })
    } catch {}
  }
}
console.log(failures ? `\n${failures} scenario(s) did not come out as expected` : '\nall as expected')
process.exit(failures ? 1 : 0)
