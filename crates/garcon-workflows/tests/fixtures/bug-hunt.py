async def run(wf, inputs):
    async def check(branch, item):
        result = await branch.start_chat_blocking("Check the proposed catalogue label.", name="verify", data={"key": item["key"], "finding": item["data"]})
        return {"finding": item["data"], "verdict": result["text"]}

    checked = await wf.each_signal("""Compare the supplied synthetic catalogue labels. Report any mismatches.
Use emit_signal("finding", key, {"label": "example", "expected": "Example"})
inside a garcon-script block, then finish with a brief plain-text summary.""", name="research", signal="finding", schema={"label": "text", "expected": "text"}, callback=check, data=inputs)
    if not checked:
        return {"run_id": wf.run_id, "checked": 0}
    result = await wf.start_chat_blocking("Summarize the verified catalogue labels.", name="report", data={"checked": checked})
    return {"run_id": wf.run_id, "chat_id": result["chat_id"], "checked": len(checked), "text": result["text"]}

workflow(name="Catalogue review", run=run, inputs={"baseline":"text", "revision":"text"})
