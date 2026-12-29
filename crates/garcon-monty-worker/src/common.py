class _g_ref:
    def __init__(self, key, display=None):
        self._g_display = display
        self._g_key = key

_g_clear = _g_ref("")
_g_silent = _g_ref("")
_g_location = [1, 1]

def _g_at(line, column, fn):
    def invoke(*args, **kwargs):
        _g_location[1] = column
        _g_location[0] = line
        return fn(*args, **kwargs)
    return invoke

def _g_fail(reason, kind=None, key=False, function=None):
    location = _g_block if reason == "failed" else _g_location
    _g_error(reason, kind, key, function, location[0], location[1])

def _g_returned(line, column, value):
    _g_location[0] = line
    _g_location[1] = column
    return value

def _g_check(x, budget, depth, measured=None, saving=False, returned=False, function=None):
    bad = "chat_data" if saving else ("result" if returned else "invalid")
    if depth > 32 or budget[0] < 1:
        _g_fail("chat_data" if saving else "limit")
    budget[0] -= 1
    t = type(x)
    if t is _g_ref and len(budget) == 2 and x._g_display is not None:
        budget[1] = True
        budget[0] -= 18 + len(x._g_display)
    elif t is str:
        if len(x) > budget[0]:
            _g_fail("chat_data" if saving else "limit")
        budget[0] -= len(x.encode())
    elif t is list or t is dict or (returned and t is tuple):
        if measured is None:
            measured = {}
        prior = measured.get(depth)
        if prior is not None and prior[0] is x:
            budget[0] -= prior[1]
            if budget[0] < 0:
                _g_fail("chat_data" if saving else "limit")
            return
        before = budget[0]
        for k in x:
            if t is dict:
                if type(k) is not str:
                    _g_fail(bad, type(k).__name__, True, function)
                _g_check(k, budget, depth + 1, measured, saving, returned, function)
                _g_check(x[k], budget, depth + 1, measured, saving, returned, function)
            else:
                _g_check(k, budget, depth + 1, measured, saving, returned, function)
        measured[depth] = (x, before - budget[0])
    elif t is int:
        if x < -9223372036854775808 or x > 9223372036854775807:
            _g_fail(bad, "int-range")
    elif x is None and (_g_workflow or returned):
        return
    elif t is not bool and t is not float:
        _g_fail(bad, t.__name__, False, function)
    if budget[0] < 0:
        _g_fail("chat_data" if saving else "limit")

def _g_args(kind, name, args):
    result = []
    budget = _g_program if kind == "declaration" and name != "bundled_text" else [_g_limit]
    if kind == "operation" or (kind == "group" and name == "each"):
        budget.append(False)
    for x in args:
        if type(x) is _g_ref:
            if not x._g_key:
                _g_fail("invalid")
            result.append(["ref", x._g_key])
        else:
            clear = []
            if name == "tickets.update" and type(x) is dict and type(x.get("patch")) is dict:
                for k in ["assignee", "parent_id"]:
                    if x["patch"].get(k) is _g_clear:
                        clear.append(k)
                if clear:
                    x = x.copy()
                    x["patch"] = x["patch"].copy()
                    for k in clear:
                        x["patch"].pop(k)
            if x is not None:
                _g_check(x, budget, 0, function=name)
                if len(budget) == 2 and budget[1]:
                    x = _g_project(x)
                    budget[1] = False
            result.append(["data", x, clear])
    return result

def _g_answer(answer):
    tag, value, extra = answer
    if tag == "checkpoint":
        ref = _g_ref(extra[0], extra[1])
        if value is None:
            return ref
        value["checkpoint"] = ref
    if tag == "ref":
        return _g_ref(value)
    if tag == "refs":
        return [_g_ref(k) for k in extra]
    if tag == "delivery":
        return [value, [_g_ref(k) for k in extra]]
    if tag == "result":
        value["checkpoint"] = _g_ref(extra)
    return value

def _g_call(kind, name, receiver, args, changes=False):
    key = None if receiver is None else receiver._g_key
    checked = _g_args(kind, name, args)
    if kind == "script":
        saved = None
        if _g_replay[0] > 0:
            _g_replay[0] -= 1
        elif changes and _g_saved is not None:
            _g_check(_g_saved, [_g_limit], 0, saving=True)
            saved = _g_saved
        return _g_answer(_g_export(kind, name, key, checked, saved, _g_location[0], _g_location[1]))
    return _g_answer(_g_export(kind, name, key, checked, _g_location[0], _g_location[1]))

def _g_project(x):
    if type(x) is _g_ref:
        return {"$checkpoint": x._g_display}
    if type(x) is list:
        return [_g_project(v) for v in x]
    if type(x) is dict:
        return {k: _g_project(x[k]) for k in x}
    return x

def _g_finish(value, saved):
    silent = value is _g_silent
    if silent:
        value = None
    if value is not None:
        budget = [_g_limit, False]
        _g_check(value, budget, 0, returned=not _g_workflow)
        if budget[1]:
            value = _g_project(value)
    if saved is not None:
        _g_check(saved, [_g_limit], 0, saving=True)
    return [silent, value, saved]

_g_block = [1, 1]

def _g_script_fail(*args, **kwargs):
    message = args[0] if args else kwargs.get("message")
    if len(args) + len(kwargs) != 1 or type(message) is not str or not message.strip():
        _g_fail("arguments", "fail")
    _g_fail("failed", message)

def _g_checked(line, column, fn, block=False):
    def invoke(*args, **kwargs):
        _g_location[1] = column
        _g_location[0] = line
        if block:
            _g_block[0] = line
            _g_block[1] = column
        result = fn(*args, **kwargs)
        _g_location[0] = 1
        _g_location[1] = 1
        return result
    return invoke

def _g_turn(value):
    if type(value) is not dict or "chat_id" not in value or "turn_id" not in value:
        _g_fail("invalid")
    return {"chat_id": value["chat_id"], "turn_id": value["turn_id"]}

def _g_copy(value):
    if type(value) is list:
        return [_g_copy(item) for item in value]
    if type(value) is dict:
        return {key: _g_copy(value[key]) for key in value}
    return value

def _g_read_data(data, key=_g_silent, default=_g_silent):
    if key is _g_silent:
        if default is not _g_silent:
            _g_fail("arguments", "get_preamble_data")
        return _g_copy(data)
    if type(key) is not str or not key or len(key.encode()) > 128 or any(ord(c) < 32 or 127 <= ord(c) <= 159 for c in key):
        _g_fail("arguments", "get_preamble_data")
    if default is not _g_silent:
        _g_check(default, [_g_limit], 0)
    if key in data:
        return _g_copy(data[key])
    if default is _g_silent:
        _g_fail("missing-key", key)
    return _g_copy(default)

def _g_script_site(line, column, name, positional, changes, data=None):
    def invoke(*args, **kwargs):
        _g_location[1] = column
        _g_location[0] = line
        if len(args) > len(positional):
            _g_fail("arguments", name)
        for i in range(len(args)):
            key = positional[i]
            if key in kwargs:
                _g_fail("arguments", name)
            kwargs[key] = args[i]
        if name in ("get_turn", "get_child_turn") and "turn" in kwargs:
            kwargs["turn"] = _g_turn(kwargs["turn"])
        elif name in ("watch_turns", "watch_child_turns") and type(kwargs.get("turns")) is list:
            kwargs["turns"] = [_g_turn(turn) for turn in kwargs["turns"]]
        if data is not None and data[1] and _g_replay[0] == 0:
            _g_fail("unavailable-data")
        if name == "get_preamble_data":
            result = _g_read_data(data[0], **kwargs)
        else:
            result = _g_call("script", name, None, [kwargs], (kwargs.get("to_file") is True) if changes is None else changes)
            if name == "set_preamble_data":
                data[0][kwargs["key"]] = _g_copy(kwargs["value"])
            elif name == "delete_preamble_data":
                data[0].pop(kwargs["key"], None)
        _g_location[0] = 1
        _g_location[1] = 1
        return result
    return invoke

def _g_emit(*args):
    return _g_call("emit", "emit_signal", None, args)

def _g_str(x):
    if type(x) is str or type(x) is int or type(x) is float or type(x) is bool:
        return str(x)
    _g_fail("str", type(x).__name__)

def _g_number(x):
    if type(x) is int or type(x) is float:
        return x
    _g_fail("number", type(x).__name__)
