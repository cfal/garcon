import asyncio
from dataclasses import dataclass

async def _g_async(kind, name, receiver, args):
    return _g_answer(await _g_wait(kind, name, receiver._g_key, _g_args(kind, name, args), _g_location[0], _g_location[1]))
