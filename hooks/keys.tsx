import type { ClientKeyEvent, ClientModule, ClientPointerEvent } from 'claude-code'

// What the hooks module hands back: the last event it has taken, and from
// which layer. A review shown again has a new one, which counts from 1.
type Props = { layer: string; taken: number }
type Item = { id: number; event: Record<string, string | number | true> }
type Local = { layer: string; next: number; waiting: Item[] }

// A clear layer over the picture that hears the keys and the pointer. A later
// post in the same frame replaces an earlier one, so each post carries every
// event not taken yet, numbered: fast typing loses nothing.
const Keys: ClientModule<Props, Local> = (props, surface) => {
  const { Box } = surface.elements
  let local = surface.state
  if (!local) {
    local = { layer: String(Math.random()), next: 1, waiting: [] }
    surface.setState(local)
    const mine = local
    const send = (event: Item['event']) => {
      mine.waiting.push({ id: mine.next++, event })
      surface.post({ layer: mine.layer, events: mine.waiting.slice(-500) })
    }
    surface.onKey((e: ClientKeyEvent) => send({ type: 'key', ...e }))
    let isDown = false
    surface.onPointer((e: ClientPointerEvent) => {
      const at = { x: Math.max(0, e.x), y: Math.max(0, e.y) }
      if (e.type === 'down' && e.button === 'left') {
        isDown = true
        send({ type: 'down', ...at })
      } else if (e.type === 'move' && isDown) {
        send({ type: 'drag', ...at })
      } else if (e.type === 'up' && isDown) {
        isDown = false
        send({ type: 'up', ...at })
      }
    })
  }
  const taken = props.layer === local.layer ? props.taken : 0
  while (local.waiting[0] && local.waiting[0].id <= taken) local.waiting.shift()
  return <Box width={surface.columns} height={surface.rows} />
}

export default Keys
