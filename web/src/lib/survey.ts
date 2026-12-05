// What this browser offers a page that wants to look below its key events.

export interface Survey {
  userAgent: string
  /** Interfaces that could, by their name, reach an input device. */
  apis: Record<string, boolean>
  /** Every property a key event has, by the interface that defines it. */
  keyboardEvent: Record<string, string[]>
  inputEvent: string[]
  /** What `UIEvent.sourceCapabilities` holds, where it exists. */
  inputDeviceCapabilities: string[] | null
  crossOriginIsolated: boolean
}

function own(proto: object | undefined): string[] {
  if (!proto) return []
  return Object.getOwnPropertyNames(proto)
    .filter((name) => {
      if (name === 'constructor') return false
      const d = Object.getOwnPropertyDescriptor(proto, name)
      // Attributes only: methods and constants say nothing about an event.
      return Boolean(d && d.get)
    })
    .sort()
}

export function survey(): Survey {
  const w = window as unknown as Record<string, { prototype?: object } | undefined>
  return {
    userAgent: navigator.userAgent,
    apis: {
      'navigator.hid (WebHID)': 'hid' in navigator,
      'navigator.usb (WebUSB)': 'usb' in navigator,
      'navigator.bluetooth (Web Bluetooth)': 'bluetooth' in navigator,
      'navigator.serial (Web Serial)': 'serial' in navigator,
      'navigator.keyboard (Keyboard API: layout map, lock)': 'keyboard' in navigator,
      'EditContext': 'EditContext' in window,
      'UIEvent.sourceCapabilities': 'sourceCapabilities' in UIEvent.prototype,
      'pointerrawupdate (raw pointer events)': 'onpointerrawupdate' in window,
      'rawkeydown / any raw keyboard event': 'onrawkeydown' in window || 'onkeyrawupdate' in window,
    },
    keyboardEvent: {
      KeyboardEvent: own(KeyboardEvent.prototype),
      UIEvent: own(UIEvent.prototype),
      Event: own(Event.prototype),
    },
    inputEvent: own(InputEvent.prototype),
    inputDeviceCapabilities: w.InputDeviceCapabilities
      ? own(w.InputDeviceCapabilities.prototype)
      : null,
    crossOriginIsolated: Boolean(window.crossOriginIsolated),
  }
}
