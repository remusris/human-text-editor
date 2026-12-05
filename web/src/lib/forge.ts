// The ways a script on the page can put text into the editor without a
// person typing it. Each is one a browser extension, a bookmarklet or the
// console could run. The probe runs them against itself to see what the
// capture makes of each.

type Forgery = (el: HTMLTextAreaElement, text: string) => void

function end(el: HTMLTextAreaElement) {
  el.focus()
  el.setSelectionRange(el.value.length, el.value.length)
}

function key(type: string, char: string) {
  return new KeyboardEvent(type, {
    key: char,
    code: `Key${char.toUpperCase()}`,
    bubbles: true,
    cancelable: true,
    composed: true,
  })
}

export const FORGERIES: Record<string, { label: string; run: Forgery }> = {
  keyEvents: {
    label: 'Dispatch keydown / keypress / keyup',
    run: (el, text) => {
      end(el)
      for (const char of text) {
        el.dispatchEvent(key('keydown', char))
        el.dispatchEvent(key('keypress', char))
        el.dispatchEvent(key('keyup', char))
      }
    },
  },
  inputEvents: {
    label: 'Dispatch beforeinput / input',
    run: (el, text) => {
      end(el)
      for (const char of text) {
        const init = { inputType: 'insertText', data: char, bubbles: true, cancelable: true }
        el.dispatchEvent(new InputEvent('beforeinput', init))
        el.dispatchEvent(new InputEvent('input', init))
      }
    },
  },
  execCommand: {
    label: "document.execCommand('insertText')",
    run: (el, text) => {
      end(el)
      document.execCommand('insertText', false, text)
    },
  },
  keyThenExecCommand: {
    label: 'Scripted keydown, then execCommand, per character',
    run: (el, text) => {
      end(el)
      for (const char of text) {
        el.dispatchEvent(key('keydown', char))
        document.execCommand('insertText', false, char)
        el.dispatchEvent(key('keyup', char))
      }
    },
  },
  assignValue: {
    label: 'element.value = …',
    run: (el, text) => {
      el.value += text
    },
  },
  setterThenInput: {
    label: 'Native value setter, then a scripted input event',
    run: (el, text) => {
      // How automation fills fields in React apps.
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
      setter.call(el, el.value + text)
      el.dispatchEvent(new InputEvent('input', { inputType: 'insertText', data: text, bubbles: true }))
    },
  },
  setRangeText: {
    label: 'element.setRangeText(…)',
    run: (el, text) => {
      el.setRangeText(text, el.value.length, el.value.length, 'end')
    },
  },
}
