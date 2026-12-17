import type { EngineInterface, Register } from 'claude-code'

const PANE = 'seamdiff'
const HELP = `/seamdiff [folder] [options]

  (none)      HEAD ↔ working tree, untracked files too
  --staged    HEAD ↔ index
  --branch    merge base with origin/main ↔ working tree
  --fetch     with --branch: fetch the default branch first
  -w          ignore whitespace

Outside a repository it opens a list to choose one from. In a review, ? shows
the keys and q closes it; the same command then opens it where you left it.`

type Size = { columns: number; rows: number }
type Frame = Size & { cells: string }
type Event = Record<string, unknown>

// One review: `seamdiff embed`, which draws frames and takes events. Closing
// the pane hides it, and the same command shows it again where it was left.
type Review = {
  // The folder and arguments it was opened with.
  call: string
  socket: string
  frame?: Frame
  // The size the program was last told.
  asked?: Size
  queue: Event[]
  isSending: boolean
  // The last event taken, and the key layer that counted it.
  layer: string
  taken: number
  // Frames shown: each gets a key of its own, or the Raster, under the layer
  // that hears the keys, is not repainted.
  count: number
}

let review: Review | undefined

const sameSize = (a: Size | undefined, b: Size | undefined) =>
  a?.columns === b?.columns && a?.rows === b?.rows

// Sends what is queued, in order, one request at a time.
async function send($: EngineInterface, to: Review, events: Event[]) {
  to.queue.push(...events)
  if (to.isSending) return
  to.isSending = true
  try {
    while (to.queue.length > 0) {
      const body = JSON.stringify(to.queue.splice(0))
      await $.http.fetch('http://seamdiff/', {
        method: 'POST',
        body,
        socketPath: to.socket,
      })
    }
  } catch {
    // The program is gone: its stream ends too, and closes the pane.
    to.queue = []
  } finally {
    to.isSending = false
  }
}

// A redraw, at most 30 a second. `$.ui.blit` would be faster; a frame of
// another size needs the redraw anyway.
function show($: EngineInterface, of: Review, frame: Frame) {
  of.frame = frame
  of.count++
  if (review === of) $.ui.invalidate('ui.render')
}

// The program of this very version: the two speak a protocol of their own.
let isInstalled = false

// Puts the program in place the first time, as `herdr plugin install` does:
// the release build, checked against the release's checksums. Resolves with
// why it could not, if so.
async function install($: EngineInterface): Promise<string | undefined> {
  if (isInstalled) return
  const root = $.plugin.root
  const env = { HERDR_PLUGIN_ROOT: root }
  const manifest = await $.fs.read(`${root}/.claude-plugin/plugin.json`)
  const wanted = `seamdiff ${JSON.parse(manifest).version}`
  const has = async () => {
    const argv = [`${root}/bin/seamdiff`, '--version']
    const { stdout } = await $.process.run(argv, { env, stdin: '' })
    return stdout.trim() === wanted
  }
  if (!(await has())) {
    $.ui.toast(`Installing ${wanted}…`)
    const argv = ['sh', `${root}/scripts/install.sh`]
    const { stderr } = await $.process.run(argv, { stdin: '', timeoutMs: 600_000 })
    if (!(await has())) return `Could not install ${wanted}:\n${stderr.trim().slice(-1500)}`
  }
  isInstalled = true
}

// Starts the program; resolves once it listens, or with why it did not.
function start(
  $: EngineInterface,
  args: string[],
  cwd: string,
  call: string,
): Promise<Review | string> {
  return new Promise(resolve => {
    void (async () => {
      let mine: Review | undefined
      let rest = ''
      let errors = ''
      try {
        const child = $.process.spawn({
          argv: [`${$.plugin.root}/bin/seamdiff`, 'embed', ...args],
          cwd,
          env: { HERDR_PLUGIN_ROOT: $.plugin.root },
        })
        for await (const { stream, text } of child) {
          if (stream === 'stderr') {
            errors += text
            continue
          }
          rest += text
          const lines = rest.split('\n')
          rest = lines.pop() ?? ''
          let last: string | undefined
          for (const line of lines) {
            if (line.startsWith('S ')) {
              mine = {
                call,
                socket: line.slice(2),
                queue: [],
                isSending: false,
                layer: '',
                taken: 0,
                count: 0,
              }
              resolve(mine)
            } else if (line.startsWith('F ')) last = line
            else if (line === 'Q' && review === mine) await $.ui.close({ id: PANE })
          }
          // Only the newest frame counts.
          if (last && mine) {
            const [, columns, rows, cells] = last.split(' ')
            show($, mine, {
              columns: Number(columns),
              rows: Number(rows),
              cells: cells ?? '',
            })
          }
        }
      } catch (error) {
        errors += String(error)
      }
      resolve(errors.trim() || 'seamdiff ended at once')
      if (mine && review === mine) {
        review = undefined
        await $.ui.close({ id: PANE })
        if (errors.trim()) $.ui.toast(errors.trim())
      }
    })()
  })
}

// Ends the program for good: another review takes its place.
function stop($: EngineInterface) {
  const old = review
  review = undefined
  if (old) void send($, old, [{ type: 'end' }])
}

// Words as a shell reads them: quotes and backslashes keep a blank in one.
function wordsOf(text: string): string[] {
  const found = text.match(/(?:\\.|"[^"]*"|'[^']*'|[^\s"'\\])+/g) ?? []
  return found.map(word =>
    word.replace(/\\(.)|"([^"]*)"|'([^']*)'/g, (_, a, b, c) => a ?? b ?? c ?? ''),
  )
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    await $.command.register({
      name: 'seamdiff',
      description: 'Review changes side by side (SeamDiff)',
      argumentHint: '[folder] [--staged | --branch]',
      immediate: true,
      isTerminalOnly: true,
    })
    return next(e)
  })

  on('command.run', { command: 'seamdiff' }, async ($, e) => {
    const args: string[] = []
    for (const word of wordsOf(e.args)) {
      if (word === '-h' || word === '--help') return { text: HELP }
      if (word === '-C') continue
      if (word.startsWith('-')) args.push(word)
      else args.push('-C', word)
    }
    // Where Claude was started, not where its last command left the shell.
    const cwd = await $.session.root()
    const call = JSON.stringify([cwd, args])
    if (review?.call === call) {
      void send($, review, [{ type: 'key', key: 'r' }])
    } else {
      const problem = await install($)
      if (problem) return { text: problem }
      stop($)
      const started = await start($, args, cwd, call)
      if (typeof started === 'string') return { text: started }
      review = started
    }
    await $.ui.open({
      id: PANE,
      title: 'SeamDiff',
      placement: 'full',
      focus: true,
      closeOnEscape: true,
    })
    return {}
  })

  on('ui.render', { component: 'Pane', requestId: PANE }, async ($, e) => {
    const { Box, Text } = $.ui.resolve(e)
    if (e.surface !== 'terminal') return <Text>SeamDiff needs the terminal.</Text>
    const { Raster, Client } = $.ui.resolve(e)
    const now = review
    if (!now) return <Text dimColor>The review is closed.</Text>
    const size = {
      columns: Math.min(512, Math.max(1, e.props.bodyColumns)),
      rows: Math.min(256, Math.max(1, e.props.scroll.bodyRows)),
    }
    if (!sameSize(now.asked, size)) {
      now.asked = size
      void send($, now, [{ type: 'size', ...size }])
    }
    const { frame } = now
    return (
      <Box width={size.columns} height={size.rows}>
        {frame && sameSize(frame, size) ? (
          <Raster key={`frame-${now.count}`} {...frame} />
        ) : (
          <Text dimColor>Loading…</Text>
        )}
        {/* Over the picture, to hear clicks too: behind it they do not arrive. */}
        <Box position="absolute" top={0} left={0} width={size.columns} height={size.rows}>
          <Client
            key="keys"
            module="./keys.tsx"
            width={size.columns}
            height={size.rows}
            props={{ layer: now.layer, taken: now.taken }}
            autoFocus
          />
        </Box>
      </Box>
    )
  })

  on('ui.message', { component: 'Pane', requestId: PANE }, async ($, e) => {
    const now = review
    const { layer, events } = e.data as {
      layer: string
      events: { id: number; event: Event }[]
    }
    if (!now) return {}
    if (now.layer !== layer) {
      now.layer = layer
      now.taken = 0
    }
    const fresh = events.filter(({ id }) => id > now.taken)
    now.taken = Math.max(now.taken, ...events.map(({ id }) => id))
    if (fresh.length > 0) void send($, now, fresh.map(({ event }) => event))
    return { props: { layer, taken: now.taken } }
  })

  on('ui.scroll', { component: 'Pane', requestId: PANE }, async ($, e, next) => {
    if (!review || e.origin.kind !== 'person' || e.by === 0) return next(e)
    const at = e.pointer
    const wheel = {
      type: e.by < 0 ? 'wheelup' : 'wheeldown',
      x: at?.column ?? 0,
      y: at?.row ?? 0,
    }
    void send($, review, Array(Math.min(20, Math.abs(e.by))).fill(wheel))
    return next({ ...e, offset: 0 })
  })
}
