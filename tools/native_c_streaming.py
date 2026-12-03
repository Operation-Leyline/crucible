"""Qualify installed C and C++ stream clients over TCP and the Rust HTTP fixture."""
from contextlib import contextmanager
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import shutil
import socket
import subprocess
import threading
import time
from urllib.request import urlopen

from sdk_test_support import ROOT, describe_sdk, run, snippets

MIME = "text/event-stream; charset=utf-8; crucible-stream=1"
ITEM = b'data: {"ready":"first"}\n\n'
COMPLETE = b"event: crucible.complete\ndata: {}\n\n"
OPENING_ERROR = b'{"__type":"WorkFailed","message":"opening failed"}'
DEFAULT_LIMIT = 1024 * 1024


def require(condition, message):
    if not condition:
        raise AssertionError(message)


@dataclass
class Reply:
    body: bytes = b""
    status: int = 200
    content_type: str = MIME
    headers: dict = field(default_factory=dict)
    hold: bool = False
    truncated: bool = False
    bytewise: bool = False
    extra_headers: tuple = ()


def raw_case(call, mode, replies, *, count=0, limit=DEFAULT_LIMIT, topic="-", requests=1):
    observed = []
    failures = queue.SimpleQueue()
    disconnected = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_args):
            pass

        def handle_request(self):
            try:
                self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                require(self.headers.get("Authorization") == "Bearer token", "missing bearer token")
                require(self.headers.get("X-Test") == "middleware", "missing middleware header")
                if self.path == "/read":
                    reply = Reply(b'{"value":"unary"}', content_type="application/json")
                else:
                    observed.append(self.command)
                    require(self.path == "/events", "unexpected streaming path")
                    accept = "text/event-stream, application/json;q=0.5" if mode == "modeled-accept" else "text/event-stream"
                    require(self.headers.get("Accept") == accept, "incorrect Accept header")
                    require(self.headers.get("Accept-Encoding") == "identity", "incorrect Accept-Encoding header")
                    if topic == "-":
                        require(self.command == "GET", "expected GET")
                    else:
                        require(self.command == "POST", "expected POST")
                        body = self.rfile.read(int(self.headers["Content-Length"]))
                        require(json.loads(body) == {"topic": topic}, "incorrect POST input")
                    reply = replies[min(len(observed), len(replies)) - 1]
                self.send_response(reply.status)
                self.send_header("Content-Type", reply.content_type)
                self.send_header("X-Request-Id", "profile-request")
                self.send_header("Connection", "close")
                for name, value in (*reply.headers.items(), *reply.extra_headers):
                    self.send_header(name, value)
                if not reply.hold:
                    self.send_header("Content-Length", str(len(reply.body) + int(reply.truncated)))
                self.end_headers()
                if reply.bytewise:
                    for byte in reply.body:
                        self.wfile.write(bytes([byte]))
                else:
                    self.wfile.write(reply.body)
                if reply.hold:
                    self.connection.settimeout(8)
                    try:
                        require(self.connection.recv(1) == b"", "client left the held response open")
                    except ConnectionResetError:
                        pass
                    disconnected.set()
            except (BrokenPipeError, ConnectionResetError):
                # A protocol failure may close while the last bytes are in flight.
                pass
            except Exception as failure:
                failures.put(failure)

        do_GET = handle_request
        do_POST = handle_request

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
        thread.start()
        try:
            call(f"http://127.0.0.1:{server.server_port}", mode, count, limit, topic)
            require(len(observed) == requests, f"{mode} sent {len(observed)} requests, expected {requests}")
            if any(reply.hold for reply in replies):
                require(disconnected.wait(2), f"{mode} left the held connection open")
            if not failures.empty():
                raise failures.get()
        finally:
            server.shutdown()
            thread.join()


def profile_checks(call):
    shared = json.loads((ROOT / "tests/conformance/response-stream.json").read_text(encoding="utf-8"))
    for case in shared["cases"]:
        wire = bytes.fromhex(case["hex"]) if "hex" in case else case["wire"].encode()
        mode = "ok" if case["valid"] else "protocol"
        if case["name"] == "unknown-union":
            mode = case["name"]
        try:
            raw_case(call, mode, [Reply(wire, bytewise=True)], count=case["items"], limit=case.get("limit", DEFAULT_LIMIT))
        except (AssertionError, subprocess.CalledProcessError) as failure:
            raise RuntimeError(f"profile {case['name']} failed") from failure
    for delimiter in (b"\n", b"\r\n", b"\r"):
        item = ITEM.replace(b"\n", delimiter)
        raw_case(call, "hold", [Reply(item, hold=True)], count=1)
        suffix = delimiter + item
        frame = b"x:" + b"x" * (254 - len(suffix)) + suffix
        raw_case(call, "ok", [Reply(frame + COMPLETE, bytewise=True)], count=1, limit=256)
        raw_case(call, "protocol", [Reply(b"x" + frame + COMPLETE, bytewise=True)], limit=256)
        if delimiter == b"\r":
            raw_case(call, "protocol", [Reply(frame, bytewise=True)], count=1, limit=256)
    raw_case(call, "ok", [Reply(ITEM * 4096 + COMPLETE)], count=4096)
    raw_case(call, "ok", [Reply(b'data: {"ready":"' + b"x" * 40000 + b'"}\n\n' + COMPLETE)], count=1)
    wide_set = json.dumps({"values": list(range(100000))}, separators=(",", ":")).encode()
    raw_case(call, "unique", [Reply(b"data: " + wide_set + b"\n\n" + COMPLETE)], count=1)
    raw_case(call, "protocol", [Reply(b'data: {"values":[{"a":[1.0],"b":true},{"b":true,"a":[1e0]}]}\n\n' + COMPLETE)])
    raw_case(call, "protocol", [Reply(b": " + b"x" * 4096 + b"\n\n" + COMPLETE)], limit=256)
    # An explicit zero uses the default limit, including the line and frame delimiters.
    default_frame = b": " + b"x" * (DEFAULT_LIMIT - 4) + b"\n\n"
    raw_case(call, "ok", [Reply(default_frame + COMPLETE)], limit=0)
    raw_case(call, "protocol", [Reply(b":" + default_frame + COMPLETE)], limit=0)
    raw_case(call, "invalid-limit", [Reply(COMPLETE)], limit=255, requests=0)
    raw_case(call, "unsupported-transport", [Reply(COMPLETE)], requests=0)
    raw_case(call, "buffered-call", [Reply(COMPLETE)], requests=0)
    raw_case(call, "ok", [Reply(COMPLETE, content_type='Text/Event-Stream; CRUCIBLE-STREAM="1"; CHARSET=UTF-8')])
    raw_case(call, "ok", [Reply(COMPLETE, content_type=r'text/event-stream; charset="ut\f-8"; crucible-stream="\1"')])
    for mime in ("text/event-stream", MIME.replace("=1", "=2"), MIME + "; crucible-stream=1",
                 MIME.replace("utf-8", "iso-8859-1")):
        raw_case(call, "open-protocol", [Reply(content_type=mime)])
    raw_case(call, "open-protocol", [Reply(headers={"Content-Encoding": "gzip"})])
    raw_case(call, "open-protocol", [Reply(headers={f"X-Metadata-{i}": "x" for i in range(256)})])
    raw_case(call, "open-protocol", [Reply(headers={"X-First": "x" * (34 * 1024), "X-Second": "y" * (34 * 1024)})])
    repeated = (("X-Repeat", "z" * (60 * 1024)),) + (("x-repeat", "x"),) * 240
    raw_case(call, "repeated-headers", [Reply(COMPLETE, extra_headers=repeated)])
    raw_case(call, "network", [Reply(ITEM, truncated=True)], count=1)
    raw_case(call, "exhausted", [Reply(COMPLETE)])
    raw_case(call, "deadline", [Reply(COMPLETE, hold=True)])
    reply = Reply(OPENING_ERROR, 503, "application/json")
    raw_case(call, "open-error", [reply], topic="open-fail")
    raw_case(call, "retry", [reply, Reply(ITEM + COMPLETE)], count=1, requests=2)
    # The server delay exceeds the total call budget. Retrying immediately
    # would send the second request and successfully open its stream.
    for truncated in (False, True):
        raw_case(call, "retry-budget", [
            Reply(OPENING_ERROR, 503, "application/json", {"Retry-After": "30"}, truncated=truncated),
            Reply(ITEM + COMPLETE),
        ])
    raw_case(call, "open-protocol", [Reply(b"x" * 257, 503, "application/json")], limit=256, topic="open-fail")
    raw_case(call, "pre-cancel", [], requests=0)
    raw_case(call, "ok", [Reply(ITEM + COMPLETE)], count=1, topic="hold")
    raw_case(call, "modeled-accept", [Reply(ITEM + COMPLETE)], count=1, topic="hold")
    raw_case(call, "idle-deadline", [Reply(ITEM + COMPLETE)])
    for mode, name, code, fields in (
        ("late", "WorkFailed", 503, {"message": "step failed"}),
        ("late-header", "HeaderFailure", 409, {"message": "late", "reason": "broken"}),
        ("late-payload", "PayloadFailure", 422, {"reason": "broken"}),
    ):
        envelope = json.dumps({"type": name, "status": code, "error": fields}).encode()
        raw_case(call, mode, [Reply(ITEM + b"event: crucible.error\ndata: " + envelope + b"\n\n",
                                    headers={"X-Reason": "opening-header", "X-Crucible-Error": "Unrelated"})], count=1)
    raw_case(call, "protocol", [Reply(
        ITEM + b'event: crucible.error\ndata: {"type":"WorkFailed","status":503,"error":{"message":"step failed"}}\n\n' + COMPLETE
    )], count=1)
    raw_case(call, "protocol", [Reply(
        b'event: crucible.error\ndata: {"type":"WorkFailed","status":503,"error":{"message":false}}\n\n'
    )])
    raw_case(call, "protocol", [Reply(b'event: crucible.complete\ndata: {"unexpected":true}\n\n')])


def read_line(stream, timeout):
    received = queue.Queue()
    threading.Thread(target=lambda: received.put(stream.readline().strip()), daemon=True).start()
    return received.get(timeout=timeout)


@contextmanager
def fixture(binary, mode):
    server = subprocess.Popen([str(binary), mode], cwd=ROOT, stdout=subprocess.PIPE, text=True)
    try:
        endpoint, control = read_line(server.stdout, timeout=30).split()
        yield endpoint, control
    finally:
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait(timeout=10)
        server.stdout.close()


def check_producer_release(control, mode):
    end = time.monotonic() + 2
    while True:
        with urlopen(control, timeout=2) as response:
            _, drops = json.load(response)
        if drops == 1:
            return
        require(time.monotonic() < end, f"producer was retained after {mode}")
        time.sleep(0.02)


def rust_checks(call):
    binary = os.environ.get("CRUCIBLE_STREAM_FIXTURE")
    if binary:
        binary = Path(binary).resolve()
    else:
        target = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
        run("cargo", "build", "--locked", "--target-dir", str(target),
            "--manifest-path", "tests/consumers/native-stream-http/Cargo.toml")
        binary = target / "debug" / ("native-stream-http.exe" if os.name == "nt" else "native-stream-http")
    for producer, mode, count, topic in (
        ("hold", "hold", 1, "-"), ("hold", "hold", 1, "hold"),
        ("hold", "drop", 0, "-"), ("hold", "cancel-before", 0, "-"),
        ("hold", "midstream", 1, "-"), ("pending", "cancel-read", 0, "-"),
        ("pending", "deadline", 0, "-"), ("hold", "idle-deadline", 0, "-"),
        ("typed", "late", 1, "-"), ("ok", "ok", 1, "ok"),
    ):
        with fixture(binary, producer) as (endpoint, control):
            call(endpoint, mode, count, DEFAULT_LIMIT, topic, before_exit=lambda: check_producer_release(control, mode))
    with fixture(binary, "hold") as (endpoint, _):
        call(endpoint, "open-error", 0, DEFAULT_LIMIT, "open-fail")


def qualify(output, language, cmake, configure, build, executable, runtime_env):
    output.mkdir(parents=True, exist_ok=True)
    package, consumer, install = (output / name for name in ("sdk", "consumer", "install"))
    option = "prefix" if language == "c" else "namespace"
    model = output / "model"
    shutil.copytree(ROOT / "tests/consumers/rust-stream-client/model", model, dirs_exist_ok=True)
    source = model / "model.cru"
    original = source.read_text(encoding="utf-8")
    input_shape = "    input { topic: string { length 1..64 } }"
    require(original.count(input_shape) == 1, "expected one streaming POST input in the shared model")
    original = original.replace("    ready: string\n}", "    ready: string\n    values: UniqueValues\n}\n\nlist UniqueValues: document { unique }")
    source.write_text(original.replace(input_shape, '''
    input {
        topic: string { length 1..64 }
        @header("Accept")
        accept?: string
    }'''.lstrip('\n')), encoding="utf-8")
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", language,
        str(model), "--out", str(package), "--package-name", "streams_client", "--" + option, "streams")
    sdk_build = output / "sdk-build"
    configure(package, sdk_build)
    build(sdk_build)
    run(cmake, "--install", str(sdk_build), "--config", "Debug", "--prefix", str(install))
    consumer.mkdir(exist_ok=True)
    test = ROOT / f"crates/crucible-codegen-{language}/tests/streaming.{language}"
    samples = []
    document = describe_sdk(f'[sdk.{language}]\npackage = "streams_client"\n{option} = "streams"\nout = "generated/{language}"\n', model)
    for _, operation, variant, code in snippets(document):
        if operation in {"Watch", "Publish"} and variant == "call":
            path = consumer / f"sample-{operation}.{language}"
            path.write_text(code, encoding="utf-8")
            samples.append(f'add_executable(sample_{operation} "{path.as_posix()}")')
    require(len(samples) == 2, "expected GET and POST streaming snippets from the SDK description")
    cmake_target = chr(36) + "{target}"
    (consumer / "CMakeLists.txt").write_text(f'''cmake_minimum_required(VERSION 3.20)
project(streaming_consumer LANGUAGES {"C" if language == "c" else "CXX"})
find_package(streams_client CONFIG REQUIRED)
add_executable(streaming "{test.as_posix()}")
{os.linesep.join(samples)}
foreach(target streaming sample_Watch sample_Publish)
  target_link_libraries({cmake_target} PRIVATE streams_client::streams_client)
  set_target_properties({cmake_target} PROPERTIES C_EXTENSIONS OFF CXX_EXTENSIONS OFF)
  if(MSVC)
    target_compile_options({cmake_target} PRIVATE /W4 /WX /D_CRT_SECURE_NO_WARNINGS)
  else()
    target_compile_options({cmake_target} PRIVATE -Wall -Wextra -Werror)
  endif()
endforeach()
''', encoding="utf-8")
    consumer_build = output / "consumer-build"
    configure(consumer, consumer_build, install)
    build(consumer_build)

    def call(endpoint, mode, count, limit, topic, *, before_exit=None):
        args = [str(executable(consumer_build, "streaming")), endpoint, mode, str(count), str(limit), topic]
        env = dict(runtime_env, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
        if before_exit is None:
            run(*args, env=env, timeout=12)
            return
        env["CRUCIBLE_VERIFY_STREAM_RELEASE"] = "1"
        with subprocess.Popen(args, env=env, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
            try:
                require(read_line(process.stdout, timeout=12) == "released", f"{mode} exited before cleanup")
                before_exit()
                require(process.poll() is None, f"{mode} exited before producer release was checked")
                process.stdin.write("\n")
                process.stdin.flush()
                require(process.wait(timeout=5) == 0, f"{mode} consumer failed")
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)

    profile_checks(call)
    rust_checks(call)
    print(f"{language} installed-package streaming passed")
