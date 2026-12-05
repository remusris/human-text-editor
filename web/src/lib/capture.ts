// What a web page can know about where its text came from.
//
// The desktop editor attributes text to a key press only if that key event is
// the one being dispatched when the text arrives. A page cannot ask the
// browser that question, so the rule here is the nearest thing the DOM
// offers: the order of events is fixed (keydown, beforeinput, input, keyup),
// so text is a keystroke if a trusted `beforeinput` of a typing kind follows
// a trusted `keydown` for that same character, with nothing in between, and
// each keydown answers for one insertion only.
//
// Everything in this file is DOM-only. What stands behind the key event
// (a keyboard, or a program posting events) is not visible from here; see
// `companion.ts` for the part that needs native code.

export type Kind =
  /** Text or an edit produced directly by a key press. */
  | 'key'
  /** From the clipboard, however the paste was triggered. */
  | 'paste'
  /** Text that arrived with no key press behind it. */
  | 'no-key-event'
  /** The text changed and the browser reported no input for it: a script wrote it. */
  | 'unattributed'

export type Verdict = 'Hardware' | 'Unverified' | 'Pending' | 'Synthetic'

export type Trust =
  | 'hardware'
  | 'unverified'
  | 'pending'
  | 'synthetic'
  | 'pasted'
  | 'no-key-event'
  | 'unattributed'

/** One DOM event, with every field that says anything about its origin. */
export interface RawEvent {
  n: number
  type: string
  isTrusted: boolean
  /** `Event.timeStamp`: milliseconds since the page's time origin. */
  timeStamp: number
  cancelable: boolean
  // Keyboard events.
  key?: string
  code?: string
  keyCode?: number
  location?: number
  repeat?: boolean
  isComposing?: boolean
  modifiers?: string
  // Input events.
  inputType?: string
  data?: string | null
  dataTransferTypes?: string[]
  // Clipboard and drag events.
  clipboardTypes?: string[]
  /** `UIEvent.sourceCapabilities` (Chromium only): null, or what it holds. */
  sourceCapabilities?: string | null
  detail?: number
}

/** What the native companion found behind a key press. */
export interface Attestation {
  verdict: Verdict
  complete: boolean
  reasons: string[]
  link?: string | null
  tap?: { dt_ms: number; source_pid: number; source_state_id: number } | null
  hid?: {
    dt_ms: number
    product: string
    manufacturer: string
    transport: string
    vendor_id: number
    product_id: number
    built_in: boolean
    virtual_device: boolean
  } | null
  dwell_ms?: number | null
}

export interface InputRecord {
  id: number
  kind: Kind
  /** What it did: insert, newline, backspace, paste, drop, composition, ... */
  action: string
  /** The `inputType` the browser gave, if it gave one. */
  inputType: string | null
  /** The text this input put into the document (may be empty). */
  text: string
  removed: number
  unixMs: number
  /** The key press behind it, or the one that triggered the paste. */
  keyDown: RawEvent | null
  keyUp: RawEvent | null
  reasons: string[]
  /** Set once the companion has answered. Absent without one. */
  attestation: Attestation | null
  /** A key record waits for the companion's answer if one is connected. */
  awaitingCompanion: boolean
}

export function trustOf(record: InputRecord | undefined): Trust {
  if (!record) return 'unattributed'
  switch (record.kind) {
    case 'paste':
      return 'pasted'
    case 'no-key-event':
      return 'no-key-event'
    case 'unattributed':
      return 'unattributed'
    case 'key': {
      const verdict = record.attestation?.verdict
      if (verdict === 'Hardware') return 'hardware'
      if (verdict === 'Synthetic') return 'synthetic'
      if (verdict === 'Unverified') return 'unverified'
      return record.awaitingCompanion ? 'pending' : 'unverified'
    }
  }
}

export const TRUST_LABEL: Record<Trust, string> = {
  hardware: 'Hardware keystroke',
  unverified: 'Keystroke, hardware not verified',
  pending: 'Verifying…',
  synthetic: 'Synthetic key event',
  pasted: 'Pasted',
  'no-key-event': 'Inserted without a key press',
  unattributed: 'Changed by a script',
}

export interface CaptureState {
  /** The text, as the capture believes it to be. */
  text: string
  /** For each UTF-16 unit of `text`, the record that produced it. */
  origins: number[]
  records: InputRecord[]
  log: RawEvent[]
}

export interface CaptureOptions {
  onChange?: (state: CaptureState) => void
  /** A trusted key event, for the companion. */
  onKey?: (event: KeyboardEvent, record: () => InputRecord | null) => void
  /** How many raw events to keep. */
  logLimit?: number
}

const TYPING: Record<string, { action: string; key: (data: string | null) => string[] }> = {
  insertText: { action: 'insert', key: (data) => (data === null ? [] : [data]) },
  insertLineBreak: { action: 'newline', key: () => ['Enter'] },
  insertParagraph: { action: 'newline', key: () => ['Enter'] },
  deleteContentBackward: { action: 'backspace', key: () => ['Backspace'] },
  deleteWordBackward: { action: 'backspace', key: () => ['Backspace'] },
  deleteSoftLineBackward: { action: 'backspace', key: () => ['Backspace'] },
  deleteHardLineBackward: { action: 'backspace', key: () => ['Backspace'] },
  deleteContentForward: { action: 'delete', key: () => ['Delete', 'd'] },
  deleteWordForward: { action: 'delete', key: () => ['Delete'] },
  deleteSoftLineForward: { action: 'delete', key: () => ['Delete', 'k'] },
  deleteHardLineForward: { action: 'delete', key: () => ['Delete', 'k'] },
}

const KEYLESS: Record<string, { kind: Kind; action: string; reason: string }> = {
  insertFromPaste: { kind: 'paste', action: 'paste', reason: 'The browser reported a paste' },
  insertFromPasteAsQuotation: {
    kind: 'paste',
    action: 'paste',
    reason: 'The browser reported a paste',
  },
  insertFromYank: { kind: 'paste', action: 'paste', reason: 'Yanked from the kill buffer' },
  insertFromDrop: {
    kind: 'no-key-event',
    action: 'drop',
    reason: 'The text was dragged in and dropped',
  },
  insertReplacementText: {
    kind: 'no-key-event',
    action: 'replacement',
    reason: 'A correction, a suggestion or a text replacement put this text in',
  },
  insertCompositionText: {
    kind: 'no-key-event',
    action: 'composition',
    reason: 'An input method composed this text; it does not map to single key presses',
  },
  insertFromComposition: {
    kind: 'no-key-event',
    action: 'composition',
    reason: 'An input method composed this text; it does not map to single key presses',
  },
  deleteCompositionText: {
    kind: 'no-key-event',
    action: 'composition',
    reason: 'An input method changed its composition',
  },
  deleteByComposition: {
    kind: 'no-key-event',
    action: 'composition',
    reason: 'An input method changed its composition',
  },
  historyUndo: { kind: 'no-key-event', action: 'undo', reason: 'Undo brought this text back' },
  historyRedo: { kind: 'no-key-event', action: 'redo', reason: 'Redo brought this text back' },
  deleteByCut: { kind: 'no-key-event', action: 'cut', reason: 'Cut to the clipboard' },
  deleteByDrag: { kind: 'no-key-event', action: 'drag', reason: 'Dragged out' },
}

const WATCHED = [
  'keydown',
  'keypress',
  'keyup',
  'beforeinput',
  'input',
  'compositionstart',
  'compositionupdate',
  'compositionend',
  'paste',
  'cut',
  'copy',
  'drop',
] as const

interface Decision {
  kind: Kind
  action: string
  inputType: string | null
  reasons: string[]
  keyDown: RawEvent | null
  /** The selection the edit is about to replace. */
  selStart: number
  selEnd: number
}

interface PendingKey {
  raw: RawEvent
  claimed: boolean
  record: InputRecord | null
}

export class Capture {
  private text: string
  private origins: number[]
  private records: InputRecord[] = []
  private log: RawEvent[] = []
  private nextId = 1
  private nextN = 1
  private key: PendingKey | null = null
  /** code -> the record of the key currently held, for its release. */
  private held = new Map<string, InputRecord>()
  private decision: Decision | null = null
  private timer: ReturnType<typeof setInterval> | null = null
  private readonly logLimit: number
  private companion = false

  constructor(
    private readonly el: HTMLTextAreaElement,
    private readonly options: CaptureOptions = {},
  ) {
    this.text = el.value
    this.origins = new Array<number>(this.text.length).fill(0)
    this.logLimit = options.logLimit ?? 400
    for (const type of WATCHED) el.addEventListener(type, this.handle, true)
    // A script can change the text without any event at all. Nothing tells
    // the page when, so look.
    this.timer = setInterval(() => this.reconcile('timer'), 200)
  }

  destroy() {
    for (const type of WATCHED) this.el.removeEventListener(type, this.handle, true)
    if (this.timer) clearInterval(this.timer)
  }

  /** Whether key records should wait for the companion's verdict. */
  setCompanion(connected: boolean) {
    this.companion = connected
  }

  state(): CaptureState {
    return { text: this.text, origins: this.origins, records: this.records, log: this.log }
  }

  record(id: number): InputRecord | undefined {
    return this.records.find((r) => r.id === id)
  }

  attest(id: number, attestation: Attestation) {
    const record = this.record(id)
    if (!record) return
    record.attestation = attestation
    if (attestation.verdict !== 'Pending') record.awaitingCompanion = false
    this.changed()
  }

  /** The companion could not be asked: the record stays as the page saw it. */
  giveUp(id: number) {
    const record = this.record(id)
    if (!record) return
    record.awaitingCompanion = false
    this.changed()
  }

  clear() {
    this.el.value = ''
    this.text = ''
    this.origins = []
    this.records = []
    this.log = []
    this.key = null
    this.decision = null
    this.held.clear()
    this.changed()
  }

  private changed() {
    this.options.onChange?.(this.state())
  }

  private handle = (event: Event) => {
    const raw = this.describe(event)
    this.log.push(raw)
    if (this.log.length > this.logLimit) this.log.splice(0, this.log.length - this.logLimit)

    switch (event.type) {
      case 'keydown':
        // A change nobody announced must not be credited to this key.
        this.reconcile('before keydown')
        this.onKeyDown(event as KeyboardEvent, raw)
        break
      case 'keyup':
        this.onKeyUp(event as KeyboardEvent, raw)
        break
      case 'beforeinput':
        this.reconcile('before input')
        this.onBeforeInput(event as InputEvent, raw)
        break
      case 'input':
        this.onInput(event as InputEvent, raw)
        break
      case 'compositionstart':
      case 'paste':
      case 'drop':
        // Whatever arrives next did not come from the last key as typing.
        if (this.key) this.key.claimed = this.key.claimed || event.type !== 'paste'
        break
    }
    this.changed()
  }

  private onKeyDown(event: KeyboardEvent, raw: RawEvent) {
    if (!event.isTrusted) {
      // A script made this event. The browser will not turn it into text,
      // and it must not vouch for text that arrives some other way.
      this.key = null
      return
    }
    const pending: PendingKey = { raw, claimed: false, record: null }
    this.key = pending
    this.options.onKey?.(event, () => pending.record)
  }

  private onKeyUp(event: KeyboardEvent, raw: RawEvent) {
    if (!event.isTrusted) return
    const record = this.held.get(event.code)
    if (record && !record.keyUp) record.keyUp = raw
    this.held.delete(event.code)
    this.options.onKey?.(event, () => record ?? null)
  }

  private onBeforeInput(event: InputEvent, raw: RawEvent) {
    if (!event.isTrusted) {
      // The browser does not act on a scripted beforeinput. Nothing to do.
      this.decision = null
      return
    }
    this.decision = this.decide(event.inputType, event.data, raw)
  }

  private onInput(event: InputEvent, raw: RawEvent) {
    let decision = this.decision
    this.decision = null
    if (!event.isTrusted) {
      // The usual way a script fills a field: set the value, then dispatch
      // `input` so the framework notices.
      this.reconcile('scripted input event')
      return
    }
    // No trusted beforeinput came first (some browsers skip it for
    // `execCommand`): judge by the input event itself.
    decision ??= this.decide(event.inputType, event.data, raw)
    this.apply(decision, raw)
  }

  private decide(inputType: string, data: string | null, raw: RawEvent): Decision {
    const base = {
      inputType: inputType || null,
      selStart: this.el.selectionStart,
      selEnd: this.el.selectionEnd,
    }
    const typing = TYPING[inputType]
    const key = this.key
    if (typing) {
      const wanted = typing.key(data)
      const reasons: string[] = []
      if (!key) {
        reasons.push('No key press came before this text')
      } else if (key.claimed) {
        reasons.push('The last key press already accounts for an earlier input')
      } else if (raw.timeStamp - key.raw.timeStamp > 1000) {
        reasons.push('The last key press was too long ago to have produced this text')
      } else if (key.raw.isComposing || key.raw.key === 'Process' || key.raw.key === 'Dead') {
        reasons.push('The last key press went to an input method, not into the text')
      } else if (!wanted.includes(key.raw.key ?? '')) {
        reasons.push(
          `The last key press was ${JSON.stringify(key.raw.key)}, which does not produce ${JSON.stringify(data ?? inputType)}`,
        )
      }
      if (key && reasons.length === 0) {
        key.claimed = true
        return {
          ...base,
          kind: 'key',
          action: typing.action,
          reasons: [
            `A trusted keydown for ${JSON.stringify(key.raw.key)} came immediately before this input`,
          ],
          keyDown: key.raw,
        }
      }
      return { ...base, kind: 'no-key-event', action: typing.action, reasons, keyDown: null }
    }
    const keyless = KEYLESS[inputType]
    if (keyless) {
      // Keep the shortcut that triggered a paste, as the desktop does.
      const trigger =
        keyless.kind === 'paste' && key && !key.claimed && raw.timeStamp - key.raw.timeStamp < 500
          ? key
          : null
      if (trigger) trigger.claimed = true
      return {
        ...base,
        kind: keyless.kind,
        action: keyless.action,
        reasons: [keyless.reason],
        keyDown: trigger?.raw ?? null,
      }
    }
    return {
      ...base,
      kind: 'no-key-event',
      action: inputType || 'input',
      reasons: [`Input of kind ${JSON.stringify(inputType)} with no key press behind it`],
      keyDown: null,
    }
  }

  private apply(decision: Decision, raw: RawEvent) {
    const change = locate(this.text, this.el.value, decision, this.el.selectionStart)
    const record: InputRecord = {
      id: this.nextId++,
      kind: decision.kind,
      action: decision.action,
      inputType: decision.inputType,
      text: this.el.value.slice(change.at, change.at + change.inserted),
      removed: change.removed,
      unixMs: performance.timeOrigin + (decision.keyDown?.timeStamp ?? raw.timeStamp),
      keyDown: decision.keyDown,
      keyUp: null,
      reasons: decision.reasons,
      attestation: null,
      awaitingCompanion: decision.kind === 'key' && this.companion,
    }
    this.records.push(record)
    this.splice(change, record.id)
    if (decision.keyDown && this.key?.raw === decision.keyDown) {
      this.key.record = record
      if (decision.keyDown.code) this.held.set(decision.keyDown.code, record)
    }
  }

  /** Bring the model in line with the element when no input said it changed. */
  private reconcile(when: string) {
    if (this.el.value === this.text) return
    const change = locate(this.text, this.el.value, null, this.el.selectionStart)
    const record: InputRecord = {
      id: this.nextId++,
      kind: 'unattributed',
      action: 'script',
      inputType: null,
      text: this.el.value.slice(change.at, change.at + change.inserted),
      removed: change.removed,
      unixMs: Date.now(),
      keyDown: null,
      keyUp: null,
      reasons: [
        `The text changed with no trusted input event (noticed: ${when}). Only a script can do that`,
      ],
      attestation: null,
      awaitingCompanion: false,
    }
    this.records.push(record)
    this.splice(change, record.id)
    if (when === 'timer') this.changed()
  }

  private splice(change: Change, id: number) {
    this.origins.splice(change.at, change.removed, ...new Array<number>(change.inserted).fill(id))
    this.text = this.el.value
  }

  private describe(event: Event): RawEvent {
    const raw: RawEvent = {
      n: this.nextN++,
      type: event.type,
      isTrusted: event.isTrusted,
      timeStamp: event.timeStamp,
      cancelable: event.cancelable,
    }
    if (event instanceof KeyboardEvent) {
      raw.key = event.key
      raw.code = event.code
      raw.keyCode = event.keyCode
      raw.location = event.location
      raw.repeat = event.repeat
      raw.isComposing = event.isComposing
      raw.modifiers = ['Alt', 'Control', 'Meta', 'Shift', 'CapsLock']
        .filter((m) => event.getModifierState(m))
        .join('+')
    }
    if (typeof InputEvent !== 'undefined' && event instanceof InputEvent) {
      raw.inputType = event.inputType
      raw.data = event.data
      raw.isComposing = event.isComposing
      raw.dataTransferTypes = event.dataTransfer ? [...event.dataTransfer.types] : undefined
    }
    if (typeof CompositionEvent !== 'undefined' && event instanceof CompositionEvent) {
      raw.data = event.data
    }
    if (typeof ClipboardEvent !== 'undefined' && event instanceof ClipboardEvent) {
      raw.clipboardTypes = event.clipboardData ? [...event.clipboardData.types] : []
    }
    if (event instanceof UIEvent) {
      raw.detail = event.detail
      if ('sourceCapabilities' in event) {
        const caps = (event as UIEvent & { sourceCapabilities: object | null }).sourceCapabilities
        raw.sourceCapabilities = caps ? describeObject(caps) : null
      }
    }
    return raw
  }
}

/** Every readable property of a platform object, own or inherited. */
export function describeObject(value: object): string {
  const out: Record<string, unknown> = {}
  for (const key in value) {
    const v = (value as Record<string, unknown>)[key]
    if (typeof v !== 'function') out[key] = v
  }
  return JSON.stringify(out)
}

interface Change {
  at: number
  removed: number
  inserted: number
}

/**
 * Where `before` was edited to give `after`. The selection the browser was
 * about to replace and the caret afterwards settle what a plain comparison
 * cannot: which of several equal characters is the new one.
 */
function locate(
  before: string,
  after: string,
  decision: Decision | null,
  caretAfter: number,
): Change {
  const delta = after.length - before.length
  const fits = (at: number, removed: number, inserted: number) =>
    at >= 0 &&
    removed >= 0 &&
    inserted >= 0 &&
    at + removed <= before.length &&
    at + inserted <= after.length &&
    before.slice(0, at) === after.slice(0, at) &&
    before.slice(at + removed) === after.slice(at + inserted)

  if (decision) {
    const removed = decision.selEnd - decision.selStart
    if (fits(decision.selStart, removed, removed + delta)) {
      return { at: decision.selStart, removed, inserted: removed + delta }
    }
  }
  // Nothing selected and text only went away: it went from where the caret is now.
  if (delta < 0 && fits(caretAfter, -delta, 0)) {
    return { at: caretAfter, removed: -delta, inserted: 0 }
  }
  // Text only arrived: it ends where the caret is now.
  if (delta > 0 && fits(caretAfter - delta, 0, delta)) {
    return { at: caretAfter - delta, removed: 0, inserted: delta }
  }
  let prefix = 0
  const limit = Math.min(before.length, after.length)
  while (prefix < limit && before[prefix] === after[prefix]) prefix++
  let suffix = 0
  while (
    suffix < limit - prefix &&
    before[before.length - 1 - suffix] === after[after.length - 1 - suffix]
  ) {
    suffix++
  }
  return {
    at: prefix,
    removed: before.length - prefix - suffix,
    inserted: after.length - prefix - suffix,
  }
}
