
_g_entries = []

def agent(**settings):
    return _g_call("declaration", "agent", None, [settings])

def shell(**settings):
    return _g_call("declaration", "shell", None, [settings])

def user_decision(**settings):
    return _g_call("declaration", "user_decision", None, [settings])

def bundled_text(path):
    return _g_call("declaration", "bundled_text", None, [path])

def workflow(name, run, inputs={}):
    _g_entries.append(run)
    _g_call("declaration", "workflow", None, [{"name": name, "inputs": inputs}])

async def _g_run():
    root = _g_call("group", "root", None, [])
    return await _g_entries[0](_g_branch(root), _g_inputs)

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

class _g_tickets:
    def __init__(self, ref):
        self.ref = ref
        self.clear = _g_clear

    async def list(self, options):
        return await _g_async("operation", "tickets.list", self.ref, [options])

    async def read(self, options):
        return await _g_async("operation", "tickets.read", self.ref, [options])

    async def history(self, options):
        return await _g_async("operation", "tickets.history", self.ref, [options])

    async def create(self, options):
        return await _g_async("operation", "tickets.create", self.ref, [options])

    async def update(self, options):
        return await _g_async("operation", "tickets.update", self.ref, [options])

    async def claim(self, options):
        return await _g_async("operation", "tickets.claim", self.ref, [options])

    async def release(self, options):
        return await _g_async("operation", "tickets.release", self.ref, [options])

    async def close(self, options):
        return await _g_async("operation", "tickets.close", self.ref, [options])

    async def reopen(self, options):
        return await _g_async("operation", "tickets.reopen", self.ref, [options])

    async def comment(self, options):
        return await _g_async("operation", "tickets.comment", self.ref, [options])

    async def comment_edit(self, options):
        return await _g_async("operation", "tickets.comment_edit", self.ref, [options])

    async def comment_delete(self, options):
        return await _g_async("operation", "tickets.comment_delete", self.ref, [options])

    async def link(self, options):
        return await _g_async("operation", "tickets.link", self.ref, [options])

    async def unlink(self, options):
        return await _g_async("operation", "tickets.unlink", self.ref, [options])

class _g_branch:
    def __init__(self, ref):
        self.ref = ref
        self.run_id = _g_run_id
        self.tickets = _g_tickets(ref)

    async def run(self, action, data={}):
        return await _g_async("operation", "run", self.ref, [action, data])

    async def fork(self, action, checkpoint, data={}):
        return await _g_async("operation", "fork", self.ref, [action, checkpoint, data])

    async def ask(self, decision, data={}):
        return await _g_async("operation", "ask", self.ref, [decision, data])

    async def start_agent(self, action, data={}):
        return await _g_async("operation", "start_agent", self.ref, [action, data])

    async def resume_agent(self, chat_id, prompt):
        return await _g_async("operation", "resume_agent", self.ref, [chat_id, prompt])

    async def stop_agent(self, chat_id, turn_id=None):
        return await _g_async("operation", "stop_agent", self.ref, [chat_id] if turn_id is None else [chat_id, turn_id])

    async def checkpoint(self, chat_id):
        return await _g_async("operation", "checkpoint", self.ref, [chat_id])

    async def list_chats(self, options={}):
        return await _g_async("operation", "list_chats", self.ref, [options])

    async def search_transcripts(self, query, options={}):
        return await _g_async("operation", "search_transcripts", self.ref, [query, options])

    async def read_chat(self, chat_id, options={}):
        return await _g_async("operation", "read_chat", self.ref, [chat_id, options])

    async def send_message(self, ids, body):
        return await _g_async("operation", "send_message", self.ref, [ids, body])

    async def schedule(self, chat_id, options):
        return await _g_async("operation", "schedule", self.ref, [chat_id, options])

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

    async def each_signal(self, producer, signal, data, callback):
        results = await self.each(producer, signal, data, {"item": callback})
        return results["item"]

    async def collect_signals(self, producer, signal, data):
        items = await self.each_signal(producer, signal, data, _g_collect)
        return [{"key": item["key"], "data": item["value"]} for item in items]
