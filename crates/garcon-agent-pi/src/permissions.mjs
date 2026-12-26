const key = Symbol.for("garcon.pi.permissionMark")
const mark = process.env.GARCON_PI_PERMISSION_MARK ?? globalThis[key]
delete process.env.GARCON_PI_PERMISSION_MARK
if (!mark) throw new Error("Missing Garcon permission mark")
globalThis[key] = mark

function describe(pi, event, cwd) {
  const tool = pi.getAllTools().find(item => item.name === event.toolName)
  const source = event.toolName === "tool_search" ? "tool-search" : event.toolName
  const call = {
    cwd,
    callId: event.toolCallId,
    parentCallId: event.parentToolCallId ?? null,
    name: event.toolName,
    builtin: tool?.sourceInfo?.path === "builtin:" + source,
    cut: false,
    sensitiveCut: false,
    omitted: false,
  }
  try {
    const input = JSON.stringify(event.input, (field, value) => {
      if (typeof value !== "string" || Buffer.byteLength(value) <= 65536) return value
      call.cut = true
      if (field === "path" || field === "command") call.sensitiveCut = true
      return Buffer.from(value).subarray(0, 65536).toString().replace(/\uFFFD$/, "")
    })
    const message = JSON.stringify({ ...call, input: JSON.parse(input) })
    if (Buffer.byteLength(message) <= 1048576) return message
  } catch {
    call.cut = true
  }
  return JSON.stringify({ ...call, omitted: true })
}

export default function (pi) {
  pi.on("session_start", (_, ctx) => ctx.ui.setStatus(mark, "ready"))
  pi.on("session_shutdown", (_, ctx) => ctx.ui.setStatus(mark, "closed"))
  pi.on("tool_call", async (event, ctx) => {
    try {
      const message = describe(pi, event, ctx.cwd)
      if (Buffer.byteLength(message) <= 1048576 &&
          await ctx.ui.confirm(mark, message, { signal: ctx.signal }) === true) return
    } catch {
      return { block: true, reason: "Garcon could not check tool permission." }
    }
    return { block: true, reason: "Garcon denied tool permission." }
  })
}
