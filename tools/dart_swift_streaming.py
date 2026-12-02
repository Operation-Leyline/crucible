"""Installed Dart and Swift stream consumers against the shared SSE vectors."""
from collections import Counter
from contextlib import contextmanager
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import socket
import tempfile
from threading import Event, Thread
import time
import zlib

from sdk_test_support import ROOT, run

MODEL = ROOT / "tests/consumers/rust-stream-client/model"
VECTORS = ROOT / "tests/conformance/response-stream.json"
PROFILE = "text/event-stream; charset=utf-8; crucible-stream=1"
ITEM = b'data: {"ready":"first"}\n\n'
COMPLETE = b"event: crucible.complete\ndata: {}\n\n"
HOLDS = {"close-unread", "close-item", "cancel", "deadline"}


@contextmanager
def fixture(language):
    cases = {case["name"]: case for case in json.loads(VECTORS.read_text())["cases"]}
    requests = Counter()
    closed = set()
    failures = []
    opening_attempts = []
    gated_cases = {"paused-timeout", "paused-live"} if language == "dart" else set()
    release_paused_items = {scenario: Event() for scenario in gated_cases}
    sent_paused_items = set()
    close_cases = {"sdk-close-1", "sdk-close-2"} if language == "dart" else {"transport-close", "sdk-close"}
    held_cases = HOLDS | close_cases | (gated_cases - {"paused-live"})

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_POST(self):
            self.handle_call()

        def do_GET(self):
            if self.path.startswith("/__closed/"):
                scenario = self.path.removeprefix("/__closed/")
                self.respond(200 if scenario in closed else 202, b"")
                return
            if self.path.startswith("/__emit/"):
                release_paused_items[self.path.removeprefix("/__emit/")].set()
                self.respond(200, b"")
                return
            if self.path.startswith("/__sent/"):
                scenario = self.path.removeprefix("/__sent/")
                self.respond(200 if scenario in sent_paused_items else 202, b"")
                return
            self.handle_call()

        def log_message(self, *_):
            pass

        def handle_call(self):
            scenario = self.headers.get("x-scenario")
            requests[scenario] += 1
            if scenario == "opening-io":
                opening_attempts.append(time.monotonic())
            try:
                assert self.path == "/events"
                assert self.headers.get("authorization") == "Bearer streaming-test"
                accept = "text/event-stream; crucible-stream=1" if scenario == "multi" else "text/event-stream"
                assert self.headers.get("accept") == accept
                if scenario in {"multi", "unsafe-opening"}:
                    assert self.command == "POST"
                    body = self.rfile.read(int(self.headers["content-length"]))
                    assert json.loads(body) == {"topic": "news"}
                else:
                    assert self.command == "GET"
                if scenario in {"gzip", "deflate", "corrupt-gzip", "large-error", "retry"}:
                    if scenario == "retry" and requests[scenario] > 1:
                        self.respond(200, COMPLETE)
                        return
                    status = 503 if scenario == "retry" else 400
                    error = {"__type": "WorkFailed", "message": "bad input"}
                    if scenario == "large-error":
                        error["message"] = "x" * 4096
                    raw = json.dumps(error).encode()
                    if scenario == "deflate":
                        raw = zlib.compress(raw)
                        encoding = "deflate"
                    else:
                        raw = gzip.compress(raw)
                        encoding = "gzip"
                        if scenario == "corrupt-gzip":
                            raw = raw[:-8] + bytes([raw[-8] ^ 1]) + raw[-7:]
                    self.respond(status, raw, "application/json",
                                 {"Content-Encoding": encoding,
                                  "X-Crucible-Error": "WorkFailed" if status == 503 else "ValidationError"})
                elif scenario == "multi":
                    self.respond(200, ITEM + b'data: {"update":{"text":"done"}}\n\n' + COMPLETE)
                elif scenario == "unsafe-opening":
                    self.respond(503, b'{"message":"cannot publish"}', "application/json",
                                 {"X-Crucible-Error": "WorkFailed"})
                elif scenario == "late":
                    self.respond(200, ITEM + b'event: crucible.error\ndata: {"type":"HeaderFailure","status":409,"error":{"message":"late","reason":"broken"}}\n\n')
                elif scenario == "malformed-late":
                    self.respond(200, b'event: crucible.error\ndata: {"type":"ValidationError","status":400,"error":{"message":false}}\n\n')
                elif scenario in {"trailing-profile", "shared-transport"}:
                    self.respond(200, COMPLETE, PROFILE + ";")
                elif scenario == "opening-io" and requests[scenario] > 1:
                    self.respond(200, COMPLETE)
                elif scenario in {"opening-io", "body-io"}:
                    self.send_response(503 if scenario == "opening-io" else 200)
                    self.send_header("Content-Type", PROFILE)
                    if scenario == "opening-io":
                        self.send_header("Retry-After", "1")
                    self.send_header("Content-Length", str(len(ITEM) + 40))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(ITEM)
                    self.close_connection = True
                elif scenario == "unsupported-profile":
                    self.respond(200, COMPLETE, "text/event-stream")
                elif scenario == "large-frame":
                    self.respond(200, b": " + b"x" * 300 + b"\n\n" + COMPLETE)
                elif scenario in held_cases | gated_cases:
                    self.send_response(200)
                    self.send_header("Content-Type", PROFILE)
                    self.send_header("Transfer-Encoding", "chunked")
                    self.send_header("Cache-Control", "no-store")
                    self.end_headers()
                    # Some URLSession implementations deliver the opening
                    # callback only after the first chunk. A comment flushes
                    # the headers without supplying an application item.
                    first = ITEM if scenario == "close-item" else b": heartbeat\n\n"
                    self.wfile.write(f"{len(first):x}\r\n".encode() + first + b"\r\n")
                    self.wfile.flush()
                    if scenario in gated_cases:
                        assert release_paused_items[scenario].wait(4), "the consumer never paused"
                        self.wfile.write(f"{len(ITEM):x}\r\n".encode() + ITEM + b"\r\n")
                        self.wfile.flush()
                        sent_paused_items.add(scenario)
                    if scenario == "paused-live":
                        self.wfile.write(f"{len(COMPLETE):x}\r\n".encode() + COMPLETE + b"\r\n0\r\n\r\n")
                        self.close_connection = True
                        return
                    self.connection.settimeout(6)
                    try:
                        assert self.connection.recv(1) == b""
                        closed.add(scenario)
                    except ConnectionResetError:
                        closed.add(scenario)
                    except socket.timeout:
                        failures.append(f"{scenario} left the connection open")
                    self.close_connection = True
                else:
                    case = cases[scenario]
                    data = bytes.fromhex(case["hex"]) if "hex" in case else case["wire"].encode("utf-8")
                    self.respond(200, data)
            except (BrokenPipeError, ConnectionResetError):
                # Profile/size refusals may close before the body is sent.
                if scenario not in {"unsupported-profile", "large-frame", "large-error", "corrupt-gzip"}:
                    failures.append(f"{scenario}: connection closed before fixture response")
            except Exception as error:
                failures.append(f"{scenario}: {error!r}")
                raise

        def respond(self, status, data, content_type=PROFILE, headers=None):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Connection", "close")
            for key, value in (headers or {}).items():
                self.send_header(key, value)
            self.end_headers()
            self.wfile.write(data)
            self.close_connection = True

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        server.daemon_threads = False
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()
    assert not failures, failures
    assert closed == held_cases, closed
    assert all(count == (2 if case in {"retry", "opening-io"} else 1)
               for case, count in requests.items()), requests
    assert len(opening_attempts) == 2 and opening_attempts[1] - opening_attempts[0] >= 0.9, opening_attempts
    assert requests.keys() == cases.keys() | held_cases | gated_cases | {
        "gzip", "deflate", "corrupt-gzip", "large-error", "retry", "multi", "late",
        "unsupported-profile", "invalid-utf8", "large-frame", "malformed-late",
        "trailing-profile", "opening-io", "body-io", "unsafe-opening",
    } | ({"shared-transport"} if language == "swift" else set()), requests


def qualify(language, output):
    sdk = output / "stream-sdk"
    consumer = output / "stream-consumer"
    consumer.mkdir()
    package = "streams_client" if language == "dart" else "Streams"
    options = ("--module-name", package) if language == "swift" else ()
    model = output / "stream-model"
    shutil.copytree(MODEL, model)
    source = next(path for path in model.glob("*.cru") if "operation Publish" in path.read_text())
    original = source.read_text()
    declaration = "input { topic: string { length 1..64 } }"
    assert declaration in original
    source.write_text(original.replace(declaration, """input {
        topic: string { length 1..64 }
        @header("Accept")
        accept?: string
    }"""))
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--",
        "generate", language, str(model), "--out", str(sdk), "--package-name", package, *options)
    if language == "dart":
        native = os.environ.get("DART", "dart")
        (consumer / "pubspec.yaml").write_text(json.dumps({
            "name": "stream_consumer", "publish_to": "none",
            "environment": {"sdk": ">=3.6.2 <4.0.0"},
            "dependencies": {package: {"path": "../stream-sdk"}},
        }), encoding="utf-8")
        shutil.copyfile(ROOT / "crates/crucible-codegen-dart/tests/stream_consumer.dart",
                        consumer / "main.dart")
        tests = sdk / "test"
        tests.mkdir()
        shutil.copyfile(ROOT / "crates/crucible-codegen-dart/tests/stream_frames_test.dart",
                        tests / "stream_frames_test.dart")
        run(native, "pub", "get", cwd=sdk)
        run(native, "analyze", cwd=sdk)
        run(native, "run", "test/stream_frames_test.dart", cwd=sdk)
        run(native, "pub", "get", cwd=consumer)
        run(native, "analyze", cwd=consumer)
        (consumer / "browser.dart").write_text("""
import 'package:streams_client/streams_client.dart';
Future<void> main() async {
  final client = StreamsClient(ClientConfig(endpoint: 'https://example.test'));
  try {
    final events = await client.watch();
    try {
      await for (final _ in events) {}
    } finally {
      events.close();
    }
  } finally {
    client.close();
  }
}
""", encoding="utf-8")
        run(native, "compile", "js", "browser.dart", "-o", "browser.js", cwd=consumer)
        command = (native, "run", "main.dart")
    else:
        native = os.environ.get("SWIFT", "swift")
        tests = sdk / "Tests/StreamFrameTests"
        tests.mkdir(parents=True)
        shutil.copyfile(ROOT / "crates/crucible-codegen-swift/tests/StreamFrameTests.swift",
                        tests / "StreamFrameTests.swift")
        manifest = sdk / "Package.swift"
        manifest.write_text(manifest.read_text().replace(
            'resources: [.process("Resources")])]',
            'resources: [.process("Resources")]), .testTarget(name: "StreamFrameTests", dependencies: ["Streams"])]'),
            encoding="utf-8")
        run(native, "test", "--jobs", "2", cwd=sdk)
        source = consumer / "Sources/StreamConsumer"
        source.mkdir(parents=True)
        (consumer / "Package.swift").write_text("""// swift-tools-version: 6.0
import PackageDescription
let package = Package(name: "StreamConsumer", platforms: [.macOS(.v12)],
    dependencies: [.package(path: "../stream-sdk")],
    targets: [.executableTarget(name: "StreamConsumer", dependencies: [
        .product(name: "Streams", package: "stream-sdk")])])
""", encoding="utf-8")
        shutil.copyfile(ROOT / "crates/crucible-codegen-swift/tests/StreamConsumer.swift",
                        source / "Main.swift")
        command = (native, "run", "--jobs", "2", "StreamConsumer")
    with fixture(language) as endpoint:
        run(*command, endpoint, str(VECTORS), cwd=consumer)


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser()
    parser.add_argument("language", choices=["dart", "swift"])
    arguments = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="crucible-stream-") as directory:
        qualify(arguments.language, Path(directory))
