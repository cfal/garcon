
_g_entries = []

def _g_site(settings):
    return _g_call("declaration", "site", None, [settings])

def _g_text(value):
    if type(value) is not str or not value.strip():
        _g_fail("invalid")
    return value

def create_model_spec(*, executor_id, agent_id, model, provider_id=None, endpoint_id=None, reasoning_effort=None):
    if endpoint_id is not None and provider_id is None:
        _g_fail("invalid")
    for option in [provider_id, endpoint_id, reasoning_effort]:
        if option is not None:
            _g_text(option)
    return {"kind": "model", "executor_id": _g_text(executor_id), "agent_id": _g_text(agent_id), "model": _g_text(model), "provider_id": provider_id, "endpoint_id": endpoint_id, "reasoning_effort": reasoning_effort}

def create_project_spec(*, executor_id, project_path):
    return {"kind": "project", "executor_id": _g_text(executor_id), "project_path": _g_text(project_path)}

def executor_of(spec):
    if type(spec) is not dict or spec.get("kind") not in ["model", "project"]:
        _g_fail("invalid")
    return _g_text(spec["executor_id"])

def _g_launch(schema):
    for key in schema:
        field = schema[key]
        if type(field) is dict:
            field = field["type"]
        if field == "model":
            model = _g_inputs[key]
            _g_inputs[key] = create_model_spec(executor_id=model["executorId"], agent_id=model["agentId"], model=model["model"], provider_id=model.get("apiProviderId"), endpoint_id=model.get("modelEndpointId"), reasoning_effort=model.get("thinkingMode"))
        elif field == "project":
            project = _g_inputs[key]
            _g_inputs[key] = create_project_spec(executor_id=project["executorId"], project_path=project["projectPath"])
    return _g_inputs

def _g_direct(branch, site, method, required):
    async def invoke(*args, **fields):
        for i in range(len(args)):
            fields[required[i]] = args[i]
        if "command" in fields:
            fields["prompt"] = fields.pop("command")
        for key in ["name", "agent_id", "permission_mode", "script_permissions", "schema", "fields", "choices"]:
            if key in fields:
                fields.pop(key)
        if method == "fork":
            checkpoint = fields.pop("checkpoint")
            return await _g_async("operation", method, branch.ref, [site, checkpoint, fields])
        if method in ["each", "each_signal", "collect_signals"]:
            signal = fields.pop("signal")
            if method == "each":
                subscribers = fields.pop("subscribers")
                return await branch.each(site, signal, fields, subscribers)
            callback = fields.pop("callback") if method == "each_signal" else _g_collect
            results = await branch.each(site, signal, fields, {"item": callback})
            if method == "each_signal":
                return results["item"]
            return [{"key": item["key"], "data": item["value"]} for item in results["item"]]
        return await _g_async("operation", method, branch.ref, [site, fields])
    return invoke

def bundled_text(path):
    return _g_call("declaration", "bundled_text", None, [path])

def workflow(name, run, inputs={}):
    _g_call("declaration", "workflow", None, [{"name": name, "inputs": inputs}])
    _g_entries.append([run, inputs.copy()])

async def _g_run():
    root = _g_call("group", "root", None, [])
    return await _g_entries[0][0](_g_branch(root), _g_launch(_g_entries[0][1]))

async def _g_member(ref, callback):
    result = await callback(_g_branch(ref))
    _g_call("branchDone", "done", ref, [])
    return result

def _g_copy_item(value):
    if type(value) is dict:
        return {key: _g_copy_item(value[key]) for key in value}
    if type(value) is list:
        return [_g_copy_item(entry) for entry in value]
    return value

async def _g_consume(ref, callback, item):
    result = await callback(_g_branch(ref), _g_copy_item(item))
    _g_call("branchDone", "done", ref, [])
    return result

async def _g_collect(branch, item):
    return item["data"]

def _g_options(options, fields):
    if options is _g_silent:
        return fields
    if fields or type(options) is not dict:
        _g_fail("invalid")
    return options

class _g_tickets:
    def __init__(self, ref):
        self.ref = ref
        self.clear = _g_clear

    async def list(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.list", self.ref, [_g_options(options, fields)])

    async def read(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.read", self.ref, [_g_options(options, fields)])

    async def history(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.history", self.ref, [_g_options(options, fields)])

    async def create(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.create", self.ref, [_g_options(options, fields)])

    async def update(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.update", self.ref, [_g_options(options, fields)])

    async def claim(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.claim", self.ref, [_g_options(options, fields)])

    async def release(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.release", self.ref, [_g_options(options, fields)])

    async def close(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.close", self.ref, [_g_options(options, fields)])

    async def reopen(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.reopen", self.ref, [_g_options(options, fields)])

    async def comment(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.comment", self.ref, [_g_options(options, fields)])

    async def comment_edit(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.comment_edit", self.ref, [_g_options(options, fields)])

    async def comment_delete(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.comment_delete", self.ref, [_g_options(options, fields)])

    async def link(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.link", self.ref, [_g_options(options, fields)])

    async def unlink(self, options=_g_silent, **fields):
        return await _g_async("operation", "tickets.unlink", self.ref, [_g_options(options, fields)])

class _g_branch:
    def __init__(self, ref):
        self.ref = ref
        self.run_id = _g_run_id
        self.tickets = _g_tickets(ref)

    async def stop_chat(self, chat_id, turn_id=None):
        return await _g_async("operation", "stop_chat", self.ref, [chat_id] if turn_id is None else [chat_id, turn_id])

    async def checkpoint(self, chat_id):
        return await _g_async("operation", "checkpoint", self.ref, [chat_id])

    async def list_chats(self, options=_g_silent, **fields):
        return await _g_async("operation", "list_chats", self.ref, [_g_options(options, fields)])

    async def search_transcripts(self, query, options=_g_silent, **fields):
        return await _g_async("operation", "search_transcripts", self.ref, [query, _g_options(options, fields)])

    async def read_chat(self, chat_id, options=_g_silent, **fields):
        return await _g_async("operation", "read_chat", self.ref, [chat_id, _g_options(options, fields)])

    async def schedule(self, chat_id, options=_g_silent, **fields):
        return await _g_async("operation", "schedule", self.ref, [chat_id, _g_options(options, fields)])

    async def sleep_until(self, instant):
        return await _g_async("operation", "sleep_until", self.ref, [instant])

    async def parallel(self, members):
        names = sorted(members)
        refs = _g_call("group", "parallel", self.ref, [names])
        values = await asyncio.gather(*[_g_member(refs[i], members[names[i]]) for i in range(len(names))])
        return dict(zip(names, values))

    async def each(self, producer, signal, data, subscribers):
        names = sorted(subscribers)
        stream = _g_call("group", "each", self.ref, [producer, signal, data, names])
        tasks = []
        positions = []
        results = {name: [] for name in names}
        while True:
            delivery = await _g_async("delivery", "next", stream, [])
            if delivery is None:
                break
            item, refs = delivery
            for i in range(len(names)):
                name = names[i]
                positions.append((name, item["key"]))
                tasks.append(asyncio.create_task(_g_consume(refs[i], subscribers[name], item)))
        if tasks:
            values = await asyncio.gather(*tasks)
            for i in range(len(values)):
                name, key = positions[i]
                results[name].append({"key": key, "value": values[i]})
        return results
