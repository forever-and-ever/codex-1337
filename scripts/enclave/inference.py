"""Project one Responses exchange onto the local model and the tools declared for this step."""

import contextlib
import http.client
import json
import os
import re
import select
import socket
import threading
from collections.abc import Generator, Iterable, Iterator
from dataclasses import dataclass, field
from enum import IntEnum
from pathlib import Path
from typing import BinaryIO, Self

from settings import Settings

ENGINE = "/engine/ipc/model.sock"
PATH = "/v1/responses"
MAX_PROMPT = 64 << 10
MAX_REQUEST = 1 << 20
MAX_STREAM = 16 << 20
MAX_FRAME = 2 << 20
type Object = dict[str, object]


def require(ok: bool) -> None:
    if not ok:
        raise ValueError("Invalid local inference")


def unique(pairs: list[tuple[str, object]]) -> Object:
    result = dict(pairs)
    require(len(pairs) == len(result))
    return result


def obj(value: object) -> Object:
    if not isinstance(value, dict):
        raise TypeError("Expected object")
    return value


def integer(value: object) -> int:
    if type(value) is not int or value < 0:
        raise ValueError("Expected count")
    return value


def decode(data: bytes) -> Object:
    return obj(json.loads(data.decode(), object_pairs_hook=unique))


def encode(value: object) -> bytes:
    return json.dumps(
        value, ensure_ascii=False, allow_nan=False, separators=(",", ":")
    ).encode()


@dataclass(frozen=True, slots=True)
class Chat:
    settings: Settings
    instructions: str = field(repr=False)

    @classmethod
    def load(cls, settings: Settings, path: Path) -> Self:
        with path.open("rb") as source:
            before = os.fstat(source.fileno())
            data = source.read(MAX_PROMPT + 1)
            after = os.fstat(source.fileno())
        require(before.st_ctime_ns == after.st_ctime_ns)
        require(len(data) == before.st_size <= MAX_PROMPT)
        text = data.decode("utf-8")
        require(bool(text.strip()) and "\x00" not in text)
        return cls(settings, text)


class Allowance(IntEnum):
    NONE = 0
    SINGLE = 1
    BATCH = 16

    @classmethod
    def resolve(cls, request: Object, declared: bool) -> "Allowance":
        choice = request.get("tool_choice", "auto")
        parallel = request.get("parallel_tool_calls", False)
        require(choice in ("auto", "none") and type(parallel) is bool)
        if not declared or choice == "none":
            return cls.NONE
        return cls.BATCH if parallel else cls.SINGLE


@dataclass(frozen=True, slots=True)
class Request:
    payload: bytes
    allowance: Allowance
    names: frozenset[str]


STRING = {"type": "string"}
SCHEMAS = {
    "workspace": ("command", {"command": STRING}),
    "web_open": (
        "targets",
        {"targets": {"type": "array", "items": STRING}, "focus": STRING},
    ),
    "web_read": ("page", {"page": STRING, "find": STRING, "focus": STRING}),
}


def declaration(raw: object) -> Object:
    tool = obj(raw)
    name = tool["name"]
    require(tool["type"] == "function" and isinstance(name, str) and name in SCHEMAS)
    required, properties = SCHEMAS[name]
    description = tool["description"]
    require(isinstance(description, str))
    schema = obj(tool["parameters"])
    require(
        schema["type"] == "object"
        and schema["required"] == [required]
        and schema["additionalProperties"] is False
        and obj(schema["properties"]) == properties
    )
    return {
        "type": "function",
        "name": name,
        "description": description,
        "parameters": schema,
        "strict": name == "workspace",
    }


def arguments(name: str, value: object) -> str:
    if not isinstance(value, str):
        raise TypeError("Missing arguments")
    fields = decode(value.encode())
    if name != "workspace":
        require(name in SCHEMAS)
        required, allowed = SCHEMAS[name]
        require(required in fields and fields.keys() <= allowed.keys())
        for key, field_value in fields.items():
            if key == "targets":
                require(isinstance(field_value, list) and 1 <= len(field_value) <= 4)
                require(
                    all(
                        isinstance(s, str) and 0 < len(s.encode()) <= 2048
                        for s in field_value
                    )
                )
            else:
                require(
                    isinstance(field_value, str) and len(field_value.encode()) <= 512
                )
        return value
    command = fields["command"]
    require(
        len(fields) == 1
        and isinstance(command, str)
        and bool(command.strip())
        and "\0" not in command
        and len(command.encode()) <= 65536
    )
    return value


def project(data: bytes, chat: Chat) -> Request:
    profile = chat.settings
    request = decode(data)
    require(request["model"] == profile.model and request["stream"] is True)
    require(request.get("store", False) is False)
    tools = request.get("tools", [])
    if not isinstance(tools, list) or len(tools) > len(SCHEMAS):
        raise ValueError("Unexpected tool list")
    declared = [declaration(tool) for tool in tools]
    names = frozenset(tool["name"] for tool in declared)
    require(len(names) == len(tools) and (profile.web or names <= {"workspace"}))
    allowance = Allowance.resolve(request, bool(declared))
    messages: list[Object] = []
    items = request["input"]
    if not isinstance(items, list):
        raise TypeError("Expected messages")
    for raw in items:
        message = obj(raw)
        if message["type"] in ("function_call", "function_call_output"):
            call = message.get("call_id")
            require(isinstance(call, str) and bool(call))
            if message["type"] == "function_call":
                require(message["name"] in SCHEMAS)
                messages.append(
                    {
                        "type": "function_call",
                        "call_id": call,
                        "name": message["name"],
                        "arguments": arguments(message["name"], message["arguments"]),
                    }
                )
            else:
                output = message["output"]
                if isinstance(output, list):
                    blocks = []
                    for part in map(obj, output):
                        text = part["text"]
                        if part["type"] != "input_text" or not isinstance(text, str):
                            raise ValueError("Expected text tool output")
                        blocks.append(text)
                    output = "\n".join(blocks)
                require(isinstance(output, str))
                messages.append(
                    {"type": "function_call_output", "call_id": call, "output": output}
                )
            continue
        require(message["type"] == "message")
        role = message["role"]
        if role == "developer":
            continue
        require(role in ("user", "assistant"))
        content = message["content"]
        if isinstance(content, list) and content:
            label = "input_text" if role == "user" else "output_text"
            parts = []
            for part in map(obj, content):
                require(part["type"] == label and isinstance(part["text"], str))
                parts.append({"type": label, "text": part["text"]})
            content = parts
        else:
            require(isinstance(content, str))
        messages.append({"type": "message", "role": role, "content": content})
    require(bool(messages))
    payload = encode(
        {
            "model": profile.model,
            "instructions": chat.instructions,
            "input": messages,
            "tools": declared if allowance else [],
            "parallel_tool_calls": allowance is Allowance.BATCH,
            "stream": True,
            "store": False,
            "max_output_tokens": profile.reply,
        }
    )
    require(len(payload) <= MAX_REQUEST)
    return Request(payload, allowance, names if allowance else frozenset())


def read_request(client: socket.socket) -> bytes:
    with client.makefile("rb") as stream:
        require(stream.readline(128) == b"POST /v1/responses HTTP/1.1\r\n")
        headers = {}
        while (line := stream.readline(8192)) != b"\r\n":
            name, sep, value = line.partition(b":")
            key = name.lower()
            require(bool(sep) and line.endswith(b"\r\n") and len(headers) < 72)
            require(
                key not in headers and re.fullmatch(rb"[-a-z0-9_]+", key) is not None
            )
            headers[key] = value.strip()
        require(
            not headers.keys()
            & {
                b"authorization",
                b"cookie",
                b"transfer-encoding",
                b"content-encoding",
            }
        )
        require(headers[b"host"] == b"127.0.0.1:8080")
        require(headers[b"content-type"] == b"application/json")
        size = headers[b"content-length"]
        require(size.isdigit() and len(size) <= 7 and 0 < int(size) <= MAX_REQUEST)
        data = stream.read(int(size))
        require(len(data) == int(size))
        return data


def chunks(stream: BinaryIO, limit: int) -> Iterator[bytes]:
    # HTTPResponse.read() also accepts some streams without the complete last chunk.
    while True:
        line = stream.readline(20)
        require(re.fullmatch(rb"[0-9a-fA-F]{1,16}\r\n", line) is not None)
        size = int(line, 16)
        require(size <= limit)
        data = stream.read(size)
        require(len(data) == size and stream.read(2) == b"\r\n")
        if size == 0:
            require(not stream.read(1))
            return
        limit -= size
        yield data


def packets(blocks: Iterable[bytes]) -> Iterator[Object]:
    pending = bytearray()
    for block in blocks:
        pending.extend(block)
        start = 0
        while (end := pending.find(b"\n\n", start)) != -1:
            frame = bytes(pending[start:end])
            start = end + 2
            if frame == b":":
                continue
            require(len(frame) <= MAX_FRAME and b"\r" not in frame)
            head, body = frame.split(b"\n")
            require(body.startswith(b"data: "))
            event = decode(body[6:])
            require(head == f"event: {event['type']}".encode("ascii"))
            event.pop("timings", None)
            event.pop("prompt_progress", None)
            yield event
        del pending[:start]
        require(len(pending) <= MAX_FRAME)
    require(not pending)


def event(kind: str, **fields: object) -> Object:
    return {"type": "response." + kind, **fields}


def frame(packet: Object) -> bytes:
    return f"event: {packet['type']}\ndata: ".encode() + encode(packet) + b"\n\n"


def ordered_output(stream: Iterator[Object], allowance: Allowance) -> Iterator[Object]:
    """Preserve each item's wire order. Only the first item can stream text."""
    # llama-server starts commands before closing the preceding text. Project
    # the bounded stream by index, then validate each item as a whole.
    slots: list[list[Object]] = []
    for packet in stream:
        kind = packet["type"]
        if kind == "response.completed":
            # Drain the HTTP terminator before exposing the final response.
            require(next(stream, None) is None)
            for slot in slots:
                yield from slot
            yield packet
            return
        if not slots and kind in ("response.created", "response.in_progress"):
            yield packet
            continue
        index = integer(packet["output_index"])
        if kind == "response.output_item.added":
            # At most one message in addition to the permitted commands.
            require(index == len(slots) and index <= allowance)
            slots.append([])
        require(index < len(slots))
        if index == 0:
            yield packet
        else:
            slots[index].append(packet)
    raise ValueError("Incomplete response")


def response_stream(
    blocks: Iterable[bytes],
    profile: Settings,
    count: int,
    *,
    allowance: Allowance,
    names: frozenset[str] = frozenset({"workspace"}),
) -> Iterator[bytes]:
    """Text may stream. No executable item leaves until the entire response checks."""
    stream = ordered_output(packets(blocks), allowance)

    def read() -> Object:
        item = next(stream, None)
        if item is None:
            raise ValueError("Incomplete response")
        return item

    first = read()
    rid = obj(first["response"])["id"]
    require(
        isinstance(rid, str) and re.fullmatch(r"resp_[A-Za-z0-9]{32}", rid) is not None
    )
    start = {"id": rid, "object": "response", "status": "in_progress"}
    require(first == event("created", response=start))
    yield frame(event("created", response=start))
    progress = event("in_progress", response=start)
    require(read() == progress)
    yield frame(progress)
    added = read()
    while added == progress:
        yield frame(progress)
        added = read()
    output: list[Object] = []
    held: list[Object] = []
    if obj(added["item"])["type"] == "message":
        final, closing = yield from preview(added, stream)
        output.append(final)
        held.extend(closing)
        added = read()
    calls = 0
    while added["type"] == "response.output_item.added":
        calls += 1
        require(calls <= allowance)
        index = len(output)
        item_id = obj(added["item"])["id"]
        if not isinstance(item_id, str) or not re.fullmatch(
            "fc_[A-Za-z0-9]{32}", item_id
        ):
            raise ValueError("Invalid command ID")
        name = obj(added["item"])["name"]
        require(name in names)
        call: Object = {
            "id": item_id,
            "type": "function_call",
            "call_id": "call_" + item_id[3:],
            "name": name,
        }
        require(not any(item["id"] == item_id for item in output))
        opening = event(
            "output_item.added",
            output_index=index,
            item={**call, "arguments": "", "status": "in_progress"},
        )
        require(added == opening)
        parts = []
        packet = read()
        while "delta" in packet:
            delta = packet["delta"]
            if not isinstance(delta, str):
                raise TypeError("Invalid argument delta")
            require(
                packet
                == event(
                    "function_call_arguments.delta",
                    output_index=index,
                    item_id=item_id,
                    delta=delta,
                )
            )
            parts.append(delta)
            packet = read()
        final = {
            **call,
            "arguments": arguments(name, "".join(parts)),
            "status": "completed",
        }
        done = event("output_item.done", output_index=index, item=final)
        require(packet == done)
        output.append(final)
        held.extend((opening, done))
        added = read()
    require(bool(output))
    terminal = added
    response = obj(terminal["response"])
    usage = obj(response["usage"])
    produced = integer(usage["output_tokens"])
    cached = integer(obj(usage["input_tokens_details"])["cached_tokens"])
    require(cached <= count and 0 < produced < profile.reply)
    require(integer(usage["input_tokens"]) == count)
    require(integer(usage["total_tokens"]) == count + produced < profile.context)
    end = event(
        "completed",
        response={
            "id": rid,
            "object": "response",
            "status": "completed",
            "created_at": integer(response["created_at"]),
            "model": profile.model,
            "output": output,
            "usage": {
                "input_tokens": count,
                "output_tokens": produced,
                "total_tokens": count + produced,
                "input_tokens_details": {"cached_tokens": cached},
            },
        },
    )
    require(terminal == end)
    for outgoing in (*held, end):
        yield frame(outgoing)


def preview(
    added: Object, stream: Iterator[Object]
) -> Generator[bytes, None, tuple[Object, list[Object]]]:
    def read() -> Object:
        item = next(stream, None)
        if item is None:
            raise ValueError("Incomplete text")
        return item

    mid = obj(added["item"])["id"]
    require(
        isinstance(mid, str) and re.fullmatch(r"msg_[A-Za-z0-9]{32}", mid) is not None
    )
    message = {"id": mid, "type": "message", "role": "assistant"}
    opening = event(
        "output_item.added",
        output_index=0,
        item={**message, "content": [], "status": "in_progress"},
    )
    require(added == opening)
    yield frame(opening)
    address = {"output_index": 0, "content_index": 0, "item_id": mid}
    initial = event(
        "content_part.added", part={"type": "output_text", "text": ""}, **address
    )
    require(read() == initial)
    yield frame(initial)

    parts = []
    packet = read()
    while "delta" in packet:
        delta = packet["delta"]
        if not isinstance(delta, str) or not delta:
            raise ValueError("Empty or invalid text delta")
        update = event("output_text.delta", delta=delta, **address)
        require(packet == update)
        parts.append(delta)
        yield frame(update)
        packet = read()
    answer = "".join(parts)
    done = event("output_text.done", text=answer, **address)
    require(bool(answer) and packet == done)
    part = {"type": "output_text", "text": answer, "annotations": [], "logprobs": []}
    content = event("content_part.done", part=part, **address)
    require(read() == content)
    final = {**message, "status": "completed", "content": [part]}
    item = event("output_item.done", item=final, output_index=0)
    require(read() == item)
    return final, [done, content, item]


@contextlib.contextmanager
def request(
    client: socket.socket, path: str, payload: bytes
) -> Iterator[http.client.HTTPResponse]:
    # The worker is single-slot. Closing the client must interrupt even a long prefill.
    with socket.socket(socket.AF_UNIX) as engine:
        engine.settimeout(180)
        engine.connect(ENGINE)
        stop = threading.Event()

        def cancel() -> None:
            poll = select.poll()
            poll.register(client, select.POLLRDHUP | select.POLLIN)
            while not stop.wait(0.1):
                if poll.poll(0):
                    with contextlib.suppress(OSError):
                        engine.shutdown(socket.SHUT_RDWR)
                    return

        watcher = threading.Thread(target=cancel)
        watcher.start()
        try:
            engine.sendall(
                (
                    f"POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n"
                    f"Content-Length: {len(payload)}\r\nConnection: close\r\n\r\n"
                ).encode()
                + payload
            )
            with http.client.HTTPResponse(engine) as reply:
                reply.begin()
                require(reply.status == 200 and not reply.headers.defects)
                require(
                    "Content-Encoding" not in reply.headers
                    and "Trailer" not in reply.headers
                )
                yield reply
        finally:
            stop.set()
            watcher.join()


def exchange(client: socket.socket, chat: Chat) -> None:
    profile = chat.settings
    client.settimeout(20)
    failure = b"400 Bad Request"
    try:
        route = project(read_request(client), chat)
        payload = route.payload
        failure = b"502 Bad Gateway"
        with request(client, PATH + "/input_tokens", payload) as reply:
            require(reply.headers.get_content_type() == "application/json")
            require(reply.length is not None and 0 < reply.length <= 4096)
            result = decode(reply.read())
            count = integer(result["input_tokens"])
            require(count > 0 and result["object"] == "response.input_tokens")
        failure = b"413 Content Too Large"
        require(count + profile.reply < profile.context)
        failure = b"502 Bad Gateway"
        with request(client, PATH, payload) as reply:
            require(reply.headers.get_content_type() == "text/event-stream")
            require(reply.headers.get_all("Transfer-Encoding") == ["chunked"])
            require("Content-Length" not in reply.headers)
            failure = b""
            client.sendall(
                b"HTTP/1.0 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            )
            for packet in response_stream(
                chunks(reply.fp, MAX_STREAM),
                profile,
                count,
                allowance=route.allowance,
                names=route.names,
            ):
                client.sendall(packet)
    except (
        KeyError,
        ValueError,
        TypeError,
        RecursionError,
        http.client.HTTPException,
        OSError,
    ):
        with contextlib.suppress(OSError):
            if failure:
                client.sendall(
                    b"HTTP/1.0 " + failure + b"\r\nContent-Length: 0\r\n\r\n"
                )
            else:
                # Never echo worker data or exception text into the transcript.
                error = {"message": "Incomplete or invalid offline model response."}
                client.sendall(
                    frame(
                        event("failed", response={"status": "failed", "error": error})
                    )
                )
