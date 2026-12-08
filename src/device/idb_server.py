# graphene idb server: runs idb CLI commands in one long-lived Python process.
#
# Each `idb` invocation spends ~0.2 s just starting Python and importing idb;
# graphene makes several per step. This keeps idb loaded and runs the same
# command lines in-process: same arguments, same output, same exit codes.
#
# Protocol (one JSON object per line):
#   request:  {"args": ["ui", "tap", "10", "20", "--udid", "..."]}
#   response: {"code": 0, "out": "...", "err": "..."}
import contextlib
import io
import json
import os
import sys

# Keep the protocol channel clean: anything else written to stdout goes to stderr.
proto = os.fdopen(os.dup(1), "w", buffering=1)
os.dup2(2, 1)

from idb.cli.main import main  # noqa: E402

proto.write(json.dumps({"ready": True}) + "\n")
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    out, err = io.StringIO(), io.StringIO()
    try:
        args = json.loads(line)["args"]
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = main(args)
    except SystemExit as e:
        code = e.code
    except BaseException as e:  # keep serving: report the failure for this command only
        code, err = 1, io.StringIO(f"{type(e).__name__}: {e}")
    code = code if isinstance(code, int) else (0 if code is None else 1)
    proto.write(json.dumps({"code": code, "out": out.getvalue(), "err": err.getvalue()}) + "\n")
