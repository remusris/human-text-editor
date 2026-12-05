// Can a page read the keyboard through WebHID, the one web API that talks to
// HID devices? Asks real Chrome for every HID device it will offer a page,
// then for keyboards specifically.
//
//   node tests/webhid.mjs [chrome|chromium]
//
// Writes tests/results/webhid.json.

import { writeFileSync } from 'node:fs'
import { chromium } from 'playwright'

const channel = process.argv[2] ?? 'chrome'
const browser = await chromium.launch({ channel, headless: false })
const page = await browser.newPage()
await page.goto((process.env.PROBE_URL ?? 'http://localhost:4517/') + '?dom-only')
const cdp = await page.context().newCDPSession(page)

// Chrome shows a chooser. Over the DevTools protocol the chooser's contents
// can be read, which is exactly the list a person would be shown.
let supported = true
await cdp.send('DeviceAccess.enable').catch(() => (supported = false))

async function offer(label, filters) {
  const prompted = new Promise((done) => {
    cdp.once('DeviceAccess.deviceRequestPrompted', done)
    setTimeout(() => done(null), 4000)
  })
  await page.evaluate((f) => {
    const button = document.createElement('button')
    button.id = 'ask'
    button.textContent = 'ask'
    button.style.cssText = 'position:fixed;top:0;left:0;z-index:99'
    button.onclick = () => {
      window.__hid = { state: 'asked' }
      navigator.hid.requestDevice({ filters: f }).then(
        (devices) =>
          (window.__hid = {
            state: 'granted',
            devices: devices.map((d) => ({
              productName: d.productName,
              vendorId: d.vendorId,
              productId: d.productId,
              collections: d.collections.map((c) => ({ usagePage: c.usagePage, usage: c.usage })),
            })),
          }),
        (error) => (window.__hid = { state: 'error', error: String(error) }),
      )
    }
    document.body.append(button)
  }, filters)
  await page.click('#ask')
  const prompt = await prompted
  let granted = null
  if (prompt) {
    // Pick the first device offered, to see which of its collections a page gets.
    if (prompt.devices.length) {
      await cdp.send('DeviceAccess.selectPrompt', { id: prompt.id, deviceId: prompt.devices[0].id })
    } else {
      await cdp.send('DeviceAccess.cancelPrompt', { id: prompt.id })
    }
    await page.waitForFunction(() => window.__hid?.state !== 'asked', null, { timeout: 4000 }).catch(() => {})
    granted = await page.evaluate(() => window.__hid)
  }
  await page.evaluate(() => document.getElementById('ask').remove())
  const result = {
    label,
    filters,
    chooserSeen: Boolean(prompt),
    offered: prompt ? prompt.devices.map((d) => d.name) : null,
    afterChoosingFirst: granted,
  }
  console.log(JSON.stringify(result, null, 1))
  return result
}

const out = {
  browser: `${channel} ${browser.version()}`,
  hidInNavigator: await page.evaluate(() => 'hid' in navigator),
  alreadyGranted: await page.evaluate(async () => (await navigator.hid.getDevices()).length),
  protocolSupport: supported,
  requests: [],
}
console.log(JSON.stringify({ ...out, requests: undefined }))
out.requests.push(await offer('any HID device', []))
out.requests.push(await offer('keyboards (Generic Desktop / Keyboard)', [{ usagePage: 0x01, usage: 0x06 }]))
out.requests.push(await offer('keypads (Generic Desktop / Keypad)', [{ usagePage: 0x01, usage: 0x07 }]))
writeFileSync(new URL('./results/webhid.json', import.meta.url), JSON.stringify(out, null, 2))
await browser.close()
