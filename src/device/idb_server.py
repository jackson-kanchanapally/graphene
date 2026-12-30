# graphene idb server: runs idb CLI commands in one long-lived Python process.
#
# Each `idb` invocation spends ~0.2 s just starting Python and importing idb;
# graphene makes several per step. This keeps idb loaded and runs the same
# command lines in-process: same arguments, same output, same exit codes.
#
# Protocol (one JSON object per line):
#   request:  {"args": ["ui", "tap", "10", "20", "--udid", "..."]}
#   response: {"code": 0, "out": "...", "err": "..."}
# Two commands are graphene's own, as idb has none like them:
#   {"args": ["--companion-path", "...", "graphene-drag", "x1", "y1", "x2", "y2", "--udid", "..."]}
#   {"args": ["--companion-path", "...", "graphene-paste", "--udid", "..."]}
import argparse
import asyncio
import contextlib
import io
import json
import logging
import os
import sys

# Keep the protocol channel clean: anything else written to stdout goes to stderr.
proto = os.fdopen(os.dup(1), "w", buffering=1)
os.dup2(2, 1)

from idb.cli.main import main  # noqa: E402


def send(a, events):
    from idb.cli import _get_client

    async def go():
        async with _get_client(a, logging.getLogger("graphene")) as client:
            await client.send_events(events)

    asyncio.run(go())
    return 0


def paste(args):
    """Command+V, as on a keyboard that is connected to the phone."""
    from idb.common.types import HIDDirection, HIDKey, HIDPress

    p = argparse.ArgumentParser()
    p.add_argument("--companion-path")
    p.add_argument("command")
    p.add_argument("--udid")
    a = p.parse_args(args)
    a.companion = None
    command, v, down, up = 227, 25, HIDDirection.DOWN, HIDDirection.UP
    keys = [(command, down), (v, down), (v, up), (command, up)]
    return send(a, [HIDPress(action=HIDKey(keycode=k), direction=d) for k, d in keys])


def drag(args):
    """Move a finger from one point to another, and let it rest there before lifting it: a list then stops where
    the finger does, instead of gliding on for 2-3 s as after `idb ui swipe`."""
    from idb.common.types import HIDDelay, HIDDirection, HIDPress, HIDTouch, Point

    p = argparse.ArgumentParser()
    p.add_argument("--companion-path")
    p.add_argument("command")
    p.add_argument("xy", nargs=4, type=float)
    p.add_argument("--udid")
    a = p.parse_args(args)
    a.companion = None
    (x1, y1, x2, y2), steps, rest = a.xy, 20, 5
    dy = 1 if y2 <= y1 else -1

    def touch(x, y, direction=HIDDirection.DOWN):
        return HIDPress(action=HIDTouch(point=Point(x=x, y=y)), direction=direction)

    events = []
    for i in range(steps + 1):
        t = i / steps
        t = t * t * (3 - 2 * t)
        events += [touch(x1 + (x2 - x1) * t, y1 + (y2 - y1) * t), HIDDelay(duration=0.009)]
    for i in range(rest):  # (a touch that does not move at all is not sent: the list would not notice the rest)
        events += [touch(x2, y2 + dy * (i % 2)), HIDDelay(duration=0.016)]
    events.append(touch(x2, y2, HIDDirection.UP))

    return send(a, events)


OWN = {"graphene-drag": drag, "graphene-paste": paste}

proto.write(json.dumps({"ready": True}) + "\n")
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    out, err = io.StringIO(), io.StringIO()
    try:
        args = json.loads(line)["args"]
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            own = next((f for name, f in OWN.items() if name in args), main)
            code = own(args)
    except SystemExit as e:
        code = e.code
    except BaseException as e:  # keep serving: report the failure for this command only
        code, err = 1, io.StringIO(f"{type(e).__name__}: {e}")
    code = code if isinstance(code, int) else (0 if code is None else 1)
    proto.write(json.dumps({"code": code, "out": out.getvalue(), "err": err.getvalue()}) + "\n")
