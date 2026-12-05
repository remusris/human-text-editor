// The page's side of the native companion.
//
// A page sees a key event and nothing below it. The companion sees the
// keyboard's own report and the window server's event, and nothing of the
// page. Putting the two together is the desktop editor's correlation with
// the browser standing where the application stands: the page says which
// key it received and when, and the companion says what was behind it.
//
// The page never learns of a key it did not itself receive.

import { createServerFn } from '@tanstack/react-start'
import type { Attestation } from './capture'

export interface CompanionStatus {
  available: boolean
  error?: string
  access?: string
  hid?: boolean
  tap?: boolean
  hidState?: string
  tapState?: string
}

const statusFn = createServerFn({ method: 'GET' }).handler(async (): Promise<CompanionStatus> => {
  const { ask } = await import('../server/companion')
  const reply = await ask({ op: 'status' })
  if (reply.error) return { available: false, error: String(reply.error) }
  return {
    available: true,
    access: String(reply.access),
    hid: Boolean(reply.hid),
    tap: Boolean(reply.tap),
    hidState: String(reply.hid_state),
    tapState: String(reply.tap_state),
  }
})

const nowFn = createServerFn({ method: 'POST' }).handler(async (): Promise<number | null> => {
  const { ask } = await import('../server/companion')
  const reply = await ask({ op: 'now' })
  return typeof reply.uptime_us === 'number' ? reply.uptime_us : null
})

interface KeyInput {
  phase: 'down' | 'up'
  code: string
  uptimeUs: number
  slackUs: number
  repeat: boolean
}

const keyFn = createServerFn({ method: 'POST' })
  .validator((input: KeyInput) => input)
  .handler(async ({ data }): Promise<number | null> => {
    const { ask } = await import('../server/companion')
    const reply = await ask({
      op: 'key',
      phase: data.phase,
      code: data.code,
      uptime_us: data.uptimeUs,
      slack_us: data.slackUs,
      repeat: data.repeat,
    })
    return typeof reply.seq === 'number' ? reply.seq : null
  })

const resolveFn = createServerFn({ method: 'POST' })
  .validator((seq: number) => seq)
  .handler(async ({ data }): Promise<Attestation | null> => {
    const { ask } = await import('../server/companion')
    const reply = await ask({ op: 'resolve', seq: data })
    if (reply.error || typeof reply.verdict !== 'string') return null
    return reply as unknown as Attestation
  })

const listenFn = createServerFn({ method: 'POST' })
  .validator((on: boolean) => on)
  .handler(async ({ data }) => {
    const { ask } = await import('../server/companion')
    await ask({ op: 'listen', on: data })
  })

export interface Calibration {
  /** Add to `Event.timeStamp` (ms) to get companion uptime, in microseconds. */
  offsetUs: number
  /** Round trip of the best sample: the offset is good to half of this. */
  roundTripMs: number
}

/**
 * Line the page's clock up with the companion's.
 *
 * `Event.timeStamp` counts from the page's time origin; the companion counts
 * system uptime. Both are steady, so their difference is a constant, found
 * the way NTP finds one: ask for the time, and assume the answer was read
 * halfway through the round trip. The quickest of several tries wins.
 */
export async function calibrate(tries = 12): Promise<Calibration | null> {
  let best: Calibration | null = null
  for (let i = 0; i < tries; i++) {
    const sent = performance.now()
    const uptimeUs = await nowFn()
    const received = performance.now()
    if (uptimeUs === null) return null
    const roundTripMs = received - sent
    if (!best || roundTripMs < best.roundTripMs) {
      best = { offsetUs: uptimeUs - ((sent + received) / 2) * 1000, roundTripMs }
    }
  }
  return best
}

export const companionStatus = () => statusFn()
export const companionListen = (on: boolean) => listenFn({ data: on })

/** Tell the companion about a key event the page received. Its handle, or null. */
export function reportKey(event: KeyboardEvent, calibration: Calibration) {
  return keyFn({
    data: {
      phase: event.type === 'keyup' ? 'up' : 'down',
      code: event.code,
      uptimeUs: event.timeStamp * 1000 + calibration.offsetUs,
      // Half the round trip is how far off the clocks can be; browsers also
      // round `timeStamp`, some to a whole millisecond.
      slackUs: (calibration.roundTripMs / 2 + 2) * 1000,
      repeat: event.repeat,
    },
  })
}

export const resolveKey = (seq: number) => resolveFn({ data: seq })
