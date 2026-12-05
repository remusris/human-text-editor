// Server side only: the bridge to the native companion.
//
// The companion is a child of this server. It needs the permission the
// desktop editor needs (Input Monitoring on macOS), and it takes it from
// whatever started the server, e.g. your terminal.

import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process'
import { existsSync } from 'node:fs'
import { resolve } from 'node:path'
import { createInterface } from 'node:readline'

type Reply = Record<string, unknown> & { id?: number; error?: string }

const BINARY =
  process.env.HTE_COMPANION ??
  resolve(process.cwd(), 'companion/target/release/hte-web-companion')

interface Link {
  child: ChildProcessWithoutNullStreams
  waiting: Map<number, (reply: Reply) => void>
  nextId: number
}

// One companion per server process, across hot reloads of this module.
const store = globalThis as typeof globalThis & { __hteCompanion?: Link | null }

function link(): Link | null {
  if (store.__hteCompanion) return store.__hteCompanion
  if (!existsSync(BINARY)) return null
  const child = spawn(BINARY, [], { stdio: ['pipe', 'pipe', 'pipe'] })
  const created: Link = { child, waiting: new Map(), nextId: 1 }
  createInterface({ input: child.stdout }).on('line', (line) => {
    try {
      const reply = JSON.parse(line) as Reply
      if (typeof reply.id !== 'number') return
      created.waiting.get(reply.id)?.(reply)
      created.waiting.delete(reply.id)
    } catch {
      // Not ours.
    }
  })
  const drop = () => {
    if (store.__hteCompanion === created) store.__hteCompanion = null
    for (const done of created.waiting.values()) done({ error: 'The companion stopped' })
    created.waiting.clear()
  }
  child.on('exit', drop)
  child.on('error', drop)
  // Writing to a companion that has just died fails with EPIPE. Unheard, that
  // error would take the whole server down with it.
  child.stdin.on('error', drop)
  process.once('exit', () => child.kill())
  store.__hteCompanion = created
  return created
}

export function companionBinary(): string {
  return BINARY
}

/** Ask the companion one thing. Resolves to `{ error }` if it cannot be asked. */
export function ask(request: Record<string, unknown>): Promise<Reply> {
  const companion = link()
  if (!companion) {
    return Promise.resolve({ error: `No companion at ${BINARY} (build it: pnpm companion)` })
  }
  const id = companion.nextId++
  return new Promise((done) => {
    const timer = setTimeout(() => {
      companion.waiting.delete(id)
      done({ error: 'The companion did not answer' })
    }, 2000)
    companion.waiting.set(id, (reply) => {
      clearTimeout(timer)
      done(reply)
    })
    companion.child.stdin.write(JSON.stringify({ ...request, id }) + '\n')
  })
}
