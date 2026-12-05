// Keys that no keyboard pressed, typed into real browser windows, and what
// each side makes of them: the page (DOM events only) and the native
// companion (the layers below the browser).
//
//   node tests/native.mjs [chromium] [chrome] [webkit]
//
// Needs the dev server (pnpm dev), the companion (pnpm companion) and the
// injector (tests/.bin/inject, built from tests/inject.swift). It opens
// browser windows and brings them to the front for a few seconds each.
// Writes tests/results/native-<browser>.json.

import { execFile } from 'node:child_process'
import { mkdirSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { chromium, webkit } from 'playwright'

const run = promisify(execFile)
const PROBE = process.env.PROBE_URL ?? 'http://localhost:4517/'
const INJECT = fileURLToPath(new URL('./.bin/inject', import.meta.url))
const BROWSERS = {
  chromium: { type: chromium, options: { channel: 'chromium' } },
  chrome: { type: chromium, options: { channel: 'chrome' } },
  webkit: { type: webkit, options: {} },
}
const wanted = process.argv.slice(2).length ? process.argv.slice(2) : Object.keys(BROWSERS)
const sleep = (ms) => new Promise((done) => setTimeout(done, ms))

async function inject(pid, text, ...flags) {
  try {
    const { stdout } = await run(INJECT, [String(pid), text, ...flags])
    return JSON.parse(stdout.trim().split('\n').pop())
  } catch (error) {
    try {
      return JSON.parse(String(error.stdout).trim().split('\n').pop())
    } catch {
      return { error: String(error) }
    }
  }
}

const SCENARIOS = [
  {
    name: 'the automation driver types "abc"',
    run: async (page) => page.keyboard.type('abc', { delay: 60 }),
  },
  {
    name: 'a program posts keys to the browser process (CGEventPostToPid) "hello"',
    run: async (_page, pid) => inject(pid, 'hello'),
  },
  {
    name: 'a program posts keys to the session, as AppleScript or a computer-use agent does (CGEventPost) "world"',
    run: async (_page, pid) => inject(pid, 'world', '--global'),
  },
]

function digest(snapshot) {
  const keys = snapshot.log.filter((e) => e.type === 'keydown')
  return {
    text: snapshot.text,
    page: {
      // What the page can say with DOM events alone.
      keydowns: keys.length,
      allTrusted: keys.length > 0 && keys.every((e) => e.isTrusted),
      kinds: [...new Set(snapshot.records.map((r) => r.kind))],
      sourceCapabilities: [...new Set(keys.map((e) => e.sourceCapabilities ?? 'n/a'))],
      firstKeydown: keys[0] ?? null,
    },
    companion: {
      verdicts: snapshot.records.map((r) => r.attestation?.verdict ?? 'none'),
      reasons: [...new Set(snapshot.records.flatMap((r) => r.attestation?.reasons ?? []))],
      tap: snapshot.records.map((r) => r.attestation?.tap ?? null),
      hid: snapshot.records.map((r) => r.attestation?.hid ?? null),
    },
    runs: snapshot.runs.map((r) => `${r.trust}:${JSON.stringify(r.text)}`),
  }
}

mkdirSync(new URL('./results/', import.meta.url), { recursive: true })
for (const name of wanted) {
  const { type, options } = BROWSERS[name]
  // launchServer, because it says which process the browser is.
  const server = await type.launchServer({ ...options, headless: false })
  // WebKit is started through a shell script; the browser is its child.
  let pid = server.process().pid
  if (name === 'webkit') {
    const { stdout } = await run('pgrep', ['-P', String(pid)]).catch(() => ({ stdout: '' }))
    pid = Number(stdout.trim().split('\n')[0]) || pid
  }
  const browser = await type.connect(server.wsEndpoint())
  const out = { browser: name, version: browser.version(), pid, scenarios: [] }
  console.log(`\n== ${name} ${browser.version()} (pid ${pid})`)
  try {
    const page = await browser.newPage()
    await page.goto(PROBE)
    await page.waitForFunction(() => window.__probe?.ready)
    await page.bringToFront()
    const start = await page.evaluate(() => window.__probe.snapshot())
    out.companion = start.companion
    out.calibration = start.calibration
    console.log(
      `   companion: ${JSON.stringify(start.companion)}  clocks ±${(start.calibration?.roundTripMs / 2).toFixed(2)} ms`,
    )

    for (const scenario of SCENARIOS) {
      await page.evaluate(() => window.__probe.clear())
      await page.focus('#editor')
      const injected = await scenario.run(page, pid)
      await sleep(1600) // the companion waits before it calls a key press unbacked
      const snapshot = await page.evaluate(() => window.__probe.snapshot())
      const result = digest(snapshot)
      out.scenarios.push({ name: scenario.name, injected: injected ?? null, ...result })
      console.log(`-- ${scenario.name}`)
      if (injected?.error) {
        // Posting to the session types into whatever is frontmost, so the
        // injector refuses unless that is the browser (it is not when the
        // screen is locked).
        console.log(`   NOT RUN: ${injected.error} (frontmost pid ${injected.frontmost ?? '?'})`)
        out.scenarios[out.scenarios.length - 1].notRun = injected.error
        continue
      }
      console.log(`   text ${JSON.stringify(result.text)}`)
      console.log(
        `   page alone:  ${result.page.keydowns} keydowns, isTrusted on all: ${result.page.allTrusted}, kind: ${result.page.kinds.join('/') || 'none'}, sourceCapabilities: ${result.page.sourceCapabilities.join(' | ')}`,
      )
      // How far the browser's timestamp for a key is from the moment the key
      // was posted, once the two clocks are lined up. This is what decides
      // whether a page's key event can be matched to a keyboard's report.
      if (injected?.posted_at_us && start.calibration) {
        const downs = snapshot.log.filter((e) => e.type === 'keydown')
        const lags = injected.posted_at_us
          .map((at, i) =>
            downs[i] ? (downs[i].timeStamp * 1000 + start.calibration.offsetUs - at) / 1000 : null,
          )
          .filter((ms) => ms !== null)
        out.scenarios[out.scenarios.length - 1].stampLagMs = lags
        if (lags.length) {
          console.log(
            `   timestamps:  the browser stamps each key ${Math.min(...lags).toFixed(2)} to ${Math.max(...lags).toFixed(2)} ms after it was posted`,
          )
        }
      }
      console.log(`   companion:   ${[...new Set(result.companion.verdicts)].join('/') || 'none'}`)
      for (const reason of result.companion.reasons) console.log(`                - ${reason}`)
      const tap = result.companion.tap.find(Boolean)
      if (tap) console.log(`                window-server event: ${JSON.stringify(tap)}`)
    }
  } finally {
    writeFileSync(
      new URL(`./results/native-${name}.json`, import.meta.url),
      JSON.stringify(out, null, 2),
    )
    await browser.close()
    await server.close()
  }
}
