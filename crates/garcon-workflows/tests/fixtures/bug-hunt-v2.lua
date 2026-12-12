local research = agent {
  name = "research",
  prompt = [[Compare the supplied synthetic catalogue labels. Report any mismatches.
Use emit_signal("finding", key, { label = "example", expected = "Example" })
inside a garcon-script block, then finish with a brief plain-text summary.]],
  signals = { finding = { label = "text", expected = "text" } }
}

local verify = agent { name = "verify", prompt = "Check the proposed catalogue label." }
local report = agent { name = "report", prompt = "Summarize the verified catalogue labels." }

return workflow {
  name = "Catalogue review",
  inputs = { baseline = "text", revision = "text" },
  run = function(wf, inputs)
    local checked = research:each_signal("finding", inputs, function(item)
      local result = verify:run { key = item.key, finding = item.data }
      return { finding = item.data, verdict = result.text }
    end)
    if #checked == 0 then return { run_id = wf.run_id, checked = 0 } end
    local result = report:run { checked = checked }
    return { run_id = wf.run_id, chat_id = result.chat_id, checked = #checked, text = result.text }
  end
}
