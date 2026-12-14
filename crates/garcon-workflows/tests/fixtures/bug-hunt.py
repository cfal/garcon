research = agent(
    name="research",
    prompt="""Compare the supplied synthetic catalogue labels. Report any mismatches.
Use emit_signal("finding", key, {"label": "example", "expected": "Example"})
inside a garcon-script block, then finish with a brief plain-text summary.""",
    signals={"finding": {"label": "text", "expected": "text"}},
)
verify = agent(name="verify", prompt="Check the proposed catalogue label.")
report = agent(name="report", prompt="Summarize the verified catalogue labels.")

async def run(wf, inputs):
    async def check(branch, item):
        result = await branch.run(verify, {"key": item["key"], "finding": item["data"]})
        return {"finding": item["data"], "verdict": result["text"]}

    checked = await wf.each_signal(research, "finding", inputs, check)
    if not checked:
        return {"run_id": wf.run_id, "checked": 0}
    result = await wf.run(report, {"checked": checked})
    return {"run_id": wf.run_id, "chat_id": result["chat_id"], "checked": len(checked), "text": result["text"]}

workflow(name="Catalogue review", run=run, inputs={"baseline":"text", "revision":"text"})
