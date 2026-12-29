"""Offline Responses peer. The script never executes text from a request."""

import json
import time
from pathlib import Path
from uuid import uuid4

from websockets.sync.server import ServerConnection, serve

CELL = """
text(await tools.exec_command({cmd:"/bin/sh /land/build.sh"}))
text(await tools.mcp__depot__vauban_system_health({}))
"""


APPROVAL = """
text(await tools.exec_command({cmd:"printf allowed > /land/approved",
    sandbox_permissions:"require_escalated", justification:"Write the synthetic marker?"}))
"""


def reply(connection: ServerConnection, *, trial: bool = True) -> None:
    def event(kind: str, **properties: object) -> None:
        connection.send(json.dumps({"type": "response." + kind, **properties}))

    for raw in connection:
        request = json.loads(raw)
        response = uuid4().hex
        event("created", response={"id": response})
        receipt = None
        if request.get("generate") is not False and not trial:
            receipt = "Offline staging · receipt " + response[:8]
        elif request.get("generate") is not False:
            with Path("/land/requests").open("a") as records:
                print(json.dumps(request), file=records)
            items = request["input"]
            outputs = [
                item["output"]
                for item in items
                if item["type"] == "custom_tool_call_output"
            ]
            approval = "approval-fixture" in str(items)
            if (
                (approval or "isolation-trial" in str(items))
                and not outputs
                and not Path("/land/started").exists()
            ):
                Path("/land/started").touch()
                event(
                    "output_item.done",
                    item={
                        "type": "custom_tool_call",
                        "call_id": "build",
                        "namespace": "functions",
                        "name": "exec",
                        "input": APPROVAL if approval else CELL,
                    },
                )
            else:
                if outputs:
                    Path("/land/result").write_text(json.dumps(outputs))
                hold = "hold-fixture" in str(items)
                if hold:
                    while not Path("/land/release").exists():
                        time.sleep(0.05)
                receipt = ("Held receipt " if hold else "Land receipt ") + response[:8]
                if outputs:
                    report = str(outputs)
                    if "verified-build" in report and "default_project" in report:
                        receipt += "\nThe sample app verified 2 × 21 = 42 and the Depot worker answered."
                    else:
                        receipt += "\nSee the tool result for details."
                if Path("/land/test-controls").exists():
                    receipt += "\n[offline link](https://example.invalid/demo)\n\x1b]52;c;bm8=\x07\u202e"
        if receipt is not None:
            event(
                "output_item.done",
                item={
                    "type": "message",
                    "role": "assistant",
                    "id": uuid4().hex,
                    "content": [{"type": "output_text", "text": receipt}],
                },
            )
        event(
            "completed",
            response={
                "id": response,
                "usage": {"input_tokens": 10, "output_tokens": 3, "total_tokens": 13},
            },
        )


if __name__ == "__main__":
    with serve(reply, "127.0.0.1", 16328) as server:
        server.serve_forever()
