import { createFileRoute } from '@tanstack/react-router'
import { useEffect, useMemo, useRef, useState } from 'react'
import {
  Capture,
  TRUST_LABEL,
  trustOf,
  type CaptureState,
  type InputRecord,
  type RawEvent,
  type Trust,
} from '../lib/capture'
import {
  calibrate,
  companionListen,
  companionStatus,
  reportKey,
  resolveKey,
  type Calibration,
  type CompanionStatus,
} from '../lib/companion'
import { FORGERIES } from '../lib/forge'
import { survey, type Survey } from '../lib/survey'

export const Route = createFileRoute('/')({ component: Probe })

const EMPTY: CaptureState = { text: '', origins: [], records: [], log: [] }
const TRUSTS: Trust[] = [
  'hardware',
  'unverified',
  'pending',
  'synthetic',
  'pasted',
  'no-key-event',
  'unattributed',
]

interface Run {
  trust: Trust
  text: string
  record: number
}

function runsOf(state: CaptureState): Run[] {
  const byId = new Map(state.records.map((r) => [r.id, r]))
  const runs: Run[] = []
  for (let i = 0; i < state.text.length; i++) {
    const id = state.origins[i] ?? 0
    const trust = trustOf(byId.get(id))
    const last = runs[runs.length - 1]
    if (last && last.trust === trust) last.text += state.text[i]
    else runs.push({ trust, text: state.text[i]!, record: id })
  }
  return runs
}

/** What the tests read. */
function snapshot(state: CaptureState, companion: CompanionStatus | null, cal: Calibration | null) {
  return {
    text: state.text,
    runs: runsOf(state),
    records: state.records.map((r) => ({ ...r, trust: trustOf(r) })),
    log: state.log,
    companion,
    calibration: cal,
  }
}

declare global {
  interface Window {
    __probe?: {
      snapshot: () => ReturnType<typeof snapshot>
      forge: (name: string, text: string) => void
      clear: () => void
      survey: () => Survey
      ready: boolean
    }
  }
}

function Probe() {
  const area = useRef<HTMLTextAreaElement>(null)
  const capture = useRef<Capture | null>(null)
  const [state, setState] = useState<CaptureState>(EMPTY)
  const [, setTick] = useState(0)
  const [companion, setCompanion] = useState<CompanionStatus | null>(null)
  const [calibration, setCalibration] = useState<Calibration | null>(null)
  const [facts, setFacts] = useState<Survey | null>(null)
  const [selected, setSelected] = useState<number | null>(null)
  const live = useRef({ state: EMPTY, companion, calibration })
  live.current = { state, companion, calibration }

  useEffect(() => {
    const el = area.current!
    // Requests reach the companion in the order the keys happened.
    let queue: Promise<unknown> = Promise.resolve()
    const inOrder = <T,>(job: () => Promise<T>): Promise<T> => {
      const next = queue.then(job, job)
      queue = next.catch(() => undefined)
      return next
    }
    const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms))

    const c = new Capture(el, {
      onChange: (next) => {
        setState(next)
        setTick((n) => n + 1)
      },
      onKey: (event, record) => {
        const cal = live.current.calibration
        if (!cal) return
        const sent = inOrder(() => reportKey(event, cal)).catch(() => null)
        if (event.type !== 'keydown') return
        void (async () => {
          const seq = await sent
          // A keyboard's report is there at once. Its absence only means
          // something after the lower layers have had time to speak.
          for (const wait of [70, 420, 600]) {
            await sleep(wait)
            const target = record()
            if (!target) continue
            if (seq === null) return c.giveUp(target.id)
            const answer = await inOrder(() => resolveKey(seq)).catch(() => null)
            if (!answer) return c.giveUp(target.id)
            c.attest(target.id, answer)
            if (answer.verdict !== 'Pending' && (answer.complete || wait === 600)) return
          }
        })()
      },
    })
    capture.current = c
    setFacts(survey())

    window.__probe = {
      snapshot: () =>
        snapshot(c.state(), live.current.companion, live.current.calibration),
      forge: (name, text) => FORGERIES[name]!.run(el, text),
      clear: () => c.clear(),
      survey,
      ready: false,
    }

    let cancelled = false
    void (async () => {
      // `?dom-only` shows what the page can tell with nothing native behind it.
      if (new URLSearchParams(location.search).has('dom-only')) {
        setCompanion({ available: false, error: 'Switched off with ?dom-only.' })
        window.__probe!.ready = true
        return
      }
      const status = await companionStatus().catch(
        (error): CompanionStatus => ({ available: false, error: String(error) }),
      )
      if (cancelled) return
      setCompanion(status)
      if (status.available && status.hid) {
        await align()
        // No focus event announces a window that was focused all along.
        if (document.hasFocus()) await companionListen(true).catch(() => undefined)
      }
      window.__probe!.ready = true
    })()

    // The two clocks can part while the machine sleeps, so line them up
    // again whenever the window is returned to.
    async function align() {
      const cal = await calibrate().catch(() => null)
      if (cancelled) return
      setCalibration(cal)
      live.current.calibration = cal
      c.setCompanion(Boolean(cal))
    }
    const onFocus = () => {
      if (!live.current.companion?.hid) return
      void companionListen(true).catch(() => undefined)
      void align()
    }
    // While the window is not typed into, the companion holds no keys at all.
    const onBlur = () => {
      if (live.current.companion?.hid) void companionListen(false).catch(() => undefined)
    }
    window.addEventListener('focus', onFocus)
    window.addEventListener('blur', onBlur)
    return () => {
      cancelled = true
      c.destroy()
      window.removeEventListener('focus', onFocus)
      window.removeEventListener('blur', onBlur)
    }
  }, [])

  const runs = useMemo(() => runsOf(state), [state, state.records.length, state.text])
  const counts = useMemo(() => {
    const out = Object.fromEntries(TRUSTS.map((t) => [t, 0])) as Record<Trust, number>
    for (const run of runs) out[run.trust] += run.text.length
    return out
  }, [runs])
  const shown = state.records.find((r) => r.id === selected) ?? null

  return (
    <main>
      <header>
        <h1>Human Text Editor: web probe</h1>
        <p>
          Type, paste, dictate or drop text below. Every character is tinted by what this page
          could find out about where it came from.
        </p>
        <CompanionLine status={companion} calibration={calibration} />
      </header>

      <section className="editor">
        <textarea
          ref={area}
          id="editor"
          rows={6}
          spellCheck={false}
          autoComplete="off"
          autoCorrect="off"
          autoCapitalize="off"
          placeholder="Type here"
        />
        <div className="tinted" aria-label="Text by provenance" data-testid="tinted">
          {runs.length === 0 ? (
            <span className="muted">Nothing yet</span>
          ) : (
            runs.map((run, i) => (
              <span
                key={i}
                className={`t-${run.trust}`}
                title={TRUST_LABEL[run.trust]}
                onClick={() => setSelected(run.record)}
              >
                {run.text}
              </span>
            ))
          )}
        </div>
        <ul className="legend">
          {TRUSTS.map((t) => (
            <li key={t} className={counts[t] ? '' : 'none'}>
              <i className={`t-${t}`} /> {TRUST_LABEL[t]} <b>{counts[t]}</b>
            </li>
          ))}
        </ul>
        <button type="button" onClick={() => capture.current?.clear()}>
          Clear
        </button>
      </section>

      <section>
        <h2>Put text in without typing it</h2>
        <p className="muted">
          Each button does what a script on this page could do. None of them is a key press.
        </p>
        <div className="buttons">
          {Object.entries(FORGERIES).map(([name, forgery]) => (
            <button
              key={name}
              type="button"
              onClick={() => forgery.run(area.current!, 'forged')}
            >
              {forgery.label}
            </button>
          ))}
        </div>
      </section>

      <section className="split">
        <div>
          <h2>Input records</h2>
          <table>
            <thead>
              <tr>
                <th>#</th>
                <th>Kind</th>
                <th>Action</th>
                <th>Text</th>
                <th>Key</th>
                <th>Verdict</th>
              </tr>
            </thead>
            <tbody>
              {[...state.records].reverse().slice(0, 60).map((r) => (
                <tr
                  key={r.id}
                  className={r.id === selected ? 'on' : ''}
                  onClick={() => setSelected(r.id)}
                >
                  <td>{r.id}</td>
                  <td>{r.kind}</td>
                  <td>{r.action}</td>
                  <td>
                    <code>{JSON.stringify(clip(r.text))}</code>
                  </td>
                  <td>{r.keyDown ? `${r.keyDown.code}` : '—'}</td>
                  <td>
                    <i className={`t-${trustOf(r)}`} /> {TRUST_LABEL[trustOf(r)]}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <div>
          <h2>Record</h2>
          {shown ? <RecordDetail record={shown} /> : <p className="muted">Click a record.</p>}
        </div>
      </section>

      <section>
        <h2>DOM events, as received</h2>
        <table className="log">
          <thead>
            <tr>
              <th>#</th>
              <th>Type</th>
              <th>isTrusted</th>
              <th>timeStamp</th>
              <th>key</th>
              <th>code</th>
              <th>inputType</th>
              <th>data</th>
              <th>Other</th>
            </tr>
          </thead>
          <tbody>
            {[...state.log].reverse().slice(0, 80).map((e) => (
              <tr key={e.n} className={e.isTrusted ? '' : 'untrusted'}>
                <td>{e.n}</td>
                <td>{e.type}</td>
                <td>{String(e.isTrusted)}</td>
                <td>{e.timeStamp.toFixed(1)}</td>
                <td>{e.key ?? ''}</td>
                <td>{e.code ?? ''}</td>
                <td>{e.inputType ?? ''}</td>
                <td>{e.data === undefined ? '' : JSON.stringify(e.data)}</td>
                <td>{other(e)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>

      {facts && <SurveyView facts={facts} />}
    </main>
  )
}

function clip(text: string) {
  return text.length > 24 ? `${text.slice(0, 24)}…` : text
}

function other(e: RawEvent) {
  const parts: string[] = []
  if (e.repeat) parts.push('repeat')
  if (e.isComposing) parts.push('composing')
  if (e.modifiers) parts.push(e.modifiers)
  if (e.clipboardTypes) parts.push(`clipboard: ${e.clipboardTypes.join(', ') || 'none'}`)
  if (e.dataTransferTypes) parts.push(`dataTransfer: ${e.dataTransferTypes.join(', ')}`)
  if (e.sourceCapabilities !== undefined) parts.push(`sourceCapabilities: ${e.sourceCapabilities}`)
  return parts.join(' · ')
}

function CompanionLine({
  status,
  calibration,
}: {
  status: CompanionStatus | null
  calibration: Calibration | null
}) {
  if (!status) return <p className="status">Looking for the native companion…</p>
  if (!status.available) {
    return (
      <p className="status off">
        <b>No native companion.</b> A key press can be told from a paste, but not from a program
        pressing keys: typed text is “hardware not verified”. <span>{status.error}</span>
      </p>
    )
  }
  if (!status.hid) {
    return (
      <p className="status off">
        <b>Companion running, keyboard layer off.</b> {status.hidState}
      </p>
    )
  }
  return (
    <p className="status on">
      <b>Native companion connected.</b> Keyboard reports: on. Window-server events:{' '}
      {status.tap ? 'on' : 'off'}.{' '}
      {calibration
        ? `Clocks aligned to ±${(calibration.roundTripMs / 2).toFixed(2)} ms.`
        : 'Clocks not aligned.'}
    </p>
  )
}

function RecordDetail({ record }: { record: InputRecord }) {
  const a = record.attestation
  return (
    <dl className="detail">
      <dt>Verdict</dt>
      <dd>
        <i className={`t-${trustOf(record)}`} /> {TRUST_LABEL[trustOf(record)]}
      </dd>
      <dt>Why</dt>
      <dd>
        <ul>
          {[...record.reasons, ...(a?.reasons ?? [])].map((reason, i) => (
            <li key={i}>{reason}</li>
          ))}
        </ul>
      </dd>
      <dt>Browser</dt>
      <dd>
        inputType <code>{record.inputType ?? 'none'}</code>
        {record.keyDown && (
          <>
            , keydown <code>{record.keyDown.code}</code> isTrusted{' '}
            <code>{String(record.keyDown.isTrusted)}</code> at{' '}
            {record.keyDown.timeStamp.toFixed(1)} ms
          </>
        )}
        {record.keyDown && record.keyUp && (
          <>, held {(record.keyUp.timeStamp - record.keyDown.timeStamp).toFixed(1)} ms</>
        )}
      </dd>
      <dt>Window server</dt>
      <dd>
        {a?.tap
          ? `event ${a.tap.dt_ms.toFixed(2)} ms from the browser's timestamp, posted by pid ${a.tap.source_pid}, source state ${a.tap.source_state_id}`
          : a
            ? 'no event seen'
            : 'not observed (no companion)'}
      </dd>
      <dt>Keyboard</dt>
      <dd>
        {a?.hid
          ? `${a.hid.product || 'keyboard'} (${a.hid.transport}${a.hid.built_in ? ', built in' : ''}) reported the key ${a.hid.dt_ms.toFixed(2)} ms from the browser's timestamp`
          : a
            ? 'no report'
            : 'not observed (no companion)'}
      </dd>
    </dl>
  )
}

function SurveyView({ facts }: { facts: Survey }) {
  return (
    <section>
      <h2>What this browser exposes</h2>
      <p className="muted">{facts.userAgent}</p>
      <table>
        <tbody>
          {Object.entries(facts.apis).map(([name, present]) => (
            <tr key={name}>
              <td>{name}</td>
              <td>{present ? 'present' : 'absent'}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p>
        Every attribute of a key event: <code>{Object.values(facts.keyboardEvent).flat().join(', ')}</code>
      </p>
      <p>
        Every attribute of an input event: <code>{facts.inputEvent.join(', ')}</code>
      </p>
      {facts.inputDeviceCapabilities && (
        <p>
          <code>sourceCapabilities</code> holds:{' '}
          <code>{facts.inputDeviceCapabilities.join(', ')}</code>
        </p>
      )}
      {facts.apis['navigator.hid (WebHID)'] && <WebHidCheck />}
    </section>
  )
}

interface HidLike {
  requestDevice: (options: { filters: object[] }) => Promise<
    {
      productName: string
      collections: { usagePage: number; usage: number }[]
    }[]
  >
}

/** WebHID is the one web API that opens HID devices. Ask it for a keyboard. */
function WebHidCheck() {
  const [answer, setAnswer] = useState<string | null>(null)
  const ask = (label: string, filters: object[]) => async () => {
    const hid = (navigator as Navigator & { hid: HidLike }).hid
    try {
      const devices = await hid.requestDevice({ filters })
      setAnswer(
        devices.length === 0
          ? `${label}: nothing was chosen (if the list was empty, the browser offered no such device).`
          : `${label}: ${devices
              .map(
                (d) =>
                  `${d.productName || 'unnamed'} with collections ${
                    d.collections
                      .map((c) => `0x${c.usagePage.toString(16)}/0x${c.usage.toString(16)}`)
                      .join(', ') || 'none readable'
                  }`,
              )
              .join('; ')}. A keyboard's keys are collection 0x1/0x6.`,
      )
    } catch (error) {
      setAnswer(`${label}: ${String(error)}`)
    }
  }
  return (
    <>
      <h2>Ask WebHID for the keyboard</h2>
      <div className="buttons">
        <button type="button" onClick={ask('Keyboards', [{ usagePage: 1, usage: 6 }])}>
          Offer me keyboards
        </button>
        <button type="button" onClick={ask('Any device', [])}>
          Offer me any HID device
        </button>
      </div>
      {answer && <p>{answer}</p>}
    </>
  )
}
