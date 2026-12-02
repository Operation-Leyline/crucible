"""Qualify an installed R SDK against profile vectors and the Rust HTTP host."""
from collections import Counter
from contextlib import contextmanager
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import re
import shutil
import subprocess
import threading
import time

from sdk_cru_packages import replace_once
from sdk_test_support import ROOT, run

VECTORS = ROOT / "tests/conformance/response-stream.json"
MODEL = ROOT / "tests/consumers/rust-stream-client/model"
PROFILE = "text/event-stream; charset=utf-8; crucible-stream=1"
COMPLETE = b"event: crucible.complete\ndata: {}\n\n"
ITEM = b'data: {"ready":"first"}\n\n'


@contextmanager
def profile_fixture():
    vectors = json.loads(VECTORS.read_text(encoding="utf-8"))["cases"]
    wire = {case["name"]: (case["wire"].encode() if "wire" in case else bytes.fromhex(case["hex"]))
            for case in vectors}
    cr_frame = b'data: {"ready":"' + b"a" * 236 + b'"}\r\r'
    wire.update({
        "frame-limit": b": " + b"a" * 140 + b"\n: " + b"b" * 140 + b"\n\n" + COMPLETE,
        "frame-exact": b'data: {"ready":"' + b"a" * (256 - len(b'data: {"ready":""}\r\n\r\n')) + b'"}\r\n\r\n' + COMPLETE,
        "frame-cr-exact": cr_frame + COMPLETE,
        "frame-cr-over": cr_frame + b"\n" + COMPLETE,
        "raw-cut": ITEM,
        "header-late": b'event: crucible.error\ndata: {"type":"HeaderFailure","status":409,"error":{"message":"late","reason":"broken"}}\n\n',
        "payload-late": b'event: crucible.error\ndata: {"type":"PayloadFailure","status":422,"error":{"reason":"broken"}}\n\n',
        "default-late": b'event: crucible.error\ndata: {"type":"DefaultEmptyReason","status":420,"error":{"message":"late"}}\n\n',
        "unknown-late": b'event: crucible.error\ndata: {"type":"FutureError","status":499,"error":{}}\n\n',
        "bad-late": b'event: crucible.error\ndata: {"type":"HeaderFailure","status":409,"error":{"message":"late","reason":null}}\n\n',
        "repeated-late": b'event: crucible.error\ndata: {"type":"PayloadFailure","status":422,"error":{"reason":"broken"}}\n\n' + COMPLETE,
        "retryable-late": ITEM + b'event: crucible.error\ndata: {"type":"WorkFailed","status":503,"error":{"message":"late"}}\n\n',
        "held-terminal": COMPLETE,
        "bulk": b"".join(f'data: {{"ready":"{i}"}}\n\n'.encode() for i in range(3000)) + COMPLETE,
        "control-without-data": b"event: crucible.complete\n\n" + COMPLETE,
        "large-utf8": ('data: {"ready":"' + "café" * 1000 + '"}\n\n').encode() + COMPLETE,
    })
    attempts = Counter()
    cut_times = []
    lock = threading.Lock()
    held_disconnected = threading.Event()
    errors = []

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_args):
            pass

        def do_GET(self):
            self.reply()

        def do_POST(self):
            self.reply()

        def reply(self):
            name = self.path.split("/")[1]
            with lock:
                attempts[name] += 1
                attempt = attempts[name]
                if name == "retry-cut":
                    cut_times.append(time.monotonic())
            if any(self.headers.get(key) != value for key, value in {
                "Authorization": "Bearer stream-token",
                "X-Stream-Middleware": "yes",
                "Accept": "text/event-stream; q=1" if name == "post" else "text/event-stream",
                "Accept-Encoding": "identity",
            }.items()):
                self.send_error(401)
                return
            if name == "post" and (self.command != "POST" or json.loads(self.rfile.read(
                    int(self.headers.get("Content-Length", 0)))) != {"topic": "fixture"}):
                self.send_error(400)
                return

            status = 200
            media = PROFILE
            body = wire.get(name, ITEM + COMPLETE)
            error = None
            if name == "opening" or (name in {"retry", "retry-cut"} and attempt == 1):
                status, media, error = (400, "application/json", "ValidationError") if name == "opening" else (503, "application/json", "WorkFailed")
                body = b'{"message":"opening failed"}'
            elif name == "error-limit":
                status, media, error = 400, "application/json", "ValidationError"
                body = b'{"message":"' + b"a" * 512 + b'"}'
            elif name in {"discarded-throttle", "named-throttle"} and attempt == 1:
                status, media = 429, "application/json"
                error = "TooManyRequests" if name == "named-throttle" else None
                body = b'{"__type":"OtherError","message":"' + b"a" * 512 + b'"}'
            elif name == "invalid-profile":
                media = "text/event-stream; crucible-stream=1; CRUCIBLE-STREAM=1"
            elif name == "quoted-profile":
                media = 'Text/Event-Stream; crucible-stream="1"; charset="UTF-8"; x-note="yes; still here"'
            elif name == "interim":
                self.wfile.write(b"HTTP/1.1 103 Early Hints\r\nContent-Type: text/plain\r\n\r\n")

            self.close_connection = True
            self.send_response(status)
            self.send_header("Connection", "close")
            self.send_header("Content-Type", media)
            self.send_header("X-Request-Id", "profile-fixture")
            if error:
                self.send_header("X-Crucible-Error", error)
            if name == "headers-limit":
                for index in range(70):
                    self.send_header(f"X-Padding-{index}", "a" * 1000)
            if name == "encoded-open":
                self.send_header("Content-Encoding", "gzip")
                body = gzip.compress(body)
            cut_error = name == "retry-cut" and attempt == 1
            if cut_error:
                self.send_header("Retry-After", "1")
            if name == "multiline-cr":
                self.send_header("Transfer-Encoding", "chunked")
            else:
                self.send_header("Content-Length", str(len(body) + (cut_error or name in {"raw-cut", "held-terminal"})))
            try:
                self.end_headers()
                if name == "multiline-cr":
                    self.wfile.write(b"".join(b"1\r\n" + bytes([byte]) + b"\r\n" for byte in body) + b"0\r\n\r\n")
                else:
                    self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                return  # The consumer can reject headers or the byte limit before EOF.
            if name == "held-terminal":
                try:
                    self.connection.settimeout(5)
                    if self.connection.recv(1) != b"":
                        errors.append("client sent bytes after opening the held terminal")
                except ConnectionResetError:
                    pass
                except OSError as error:
                    errors.append(f"waiting for held terminal disconnect failed: {error}")
                finally:
                    held_disconnected.set()

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
        if not held_disconnected.wait(timeout=5):
            errors.append("held terminal handler did not observe the disconnect")
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
    if errors:
        raise RuntimeError("; ".join(errors))
    expected = Counter(dict.fromkeys(wire, 1))
    expected.update({"opening": 1, "retry": 2, "retry-cut": 2, "post": 1, "error-limit": 1,
                     "discarded-throttle": 1, "named-throttle": 2, "headers-limit": 1, "encoded-open": 1,
                     "invalid-profile": 1, "quoted-profile": 1, "interim": 1})
    if attempts != expected:
        raise RuntimeError(f"R stream request counts differ: {attempts - expected=} {expected - attempts=}")
    if cut_times[1] - cut_times[0] < 0.95:
        raise RuntimeError("R retried a cut opening error before its Retry-After delay")


@contextmanager
def rust_fixture(binary, mode):
    with subprocess.Popen([str(binary), mode], stdout=subprocess.PIPE, text=True) as process:
        banner = queue.Queue()

        def drain():
            banner.put(process.stdout.readline())
            for _ in process.stdout:
                pass

        threading.Thread(target=drain, daemon=True).start()
        try:
            endpoints = banner.get(timeout=30).split()
            if len(endpoints) != 2 or any(not url.startswith("http://127.0.0.1:") for url in endpoints):
                raise RuntimeError(f"invalid native stream fixture endpoints: {endpoints}")
            yield endpoints
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=10)


def qualify_streaming(output, generate, r, rscript):
    output.mkdir(exist_ok=True)
    fixture = os.environ.get("CRUCIBLE_STREAM_FIXTURE")
    if fixture:
        binary = Path(fixture).resolve()
    else:
        run("cargo", "build", "--locked", "-q", "--manifest-path", "tests/consumers/native-stream-http/Cargo.toml")
        target = ROOT / os.environ.get("CARGO_TARGET_DIR", "tests/consumers/native-stream-http/target")
        binary = target / "debug" / ("native-stream-http.exe" if os.name == "nt" else "native-stream-http")
    consumer = ROOT / "crates/crucible-codegen-r/tests/streaming.R"
    for docs in (True, False):
        variant = output / ("docs" if docs else "no-docs")
        library = variant / "library"
        library.mkdir(parents=True, exist_ok=True)
        model = variant / "model"
        shutil.copytree(MODEL, model, dirs_exist_ok=True)
        replace_once(model, "    input { topic: string { length 1..64 } }", """    input {
        topic: string { length 1..64 }
        @header("Accept")
        streamAccept?: string
    }""")
        replace_once(model, "    errors [ValidationError,", "    errors [TooManyRequests, ValidationError,")
        path = model / "model.cru"
        source = path.read_text(encoding="utf-8") + """
error TooManyRequests {
    status 429
    retryable throttling
    message: string
}
"""
        if not docs:
            source, count = re.subn(r'(?m)^    errorDocs [^\n]*\n', '', source)
            if count != 1:
                raise RuntimeError("expected one errorDocs line in the stream fixture")
        path.write_text(source, encoding="utf-8", newline="\n")
        sdk = variant / "sdk"
        generate(model, sdk, "streams.client")
        run(r, "CMD", "build", "--no-manual", "--no-build-vignettes", str(sdk), cwd=variant)
        run(r, "CMD", "INSTALL", "--no-multiarch", "-l", str(library), str(variant / "streams.client_0.0.0.tar.gz"))
        with profile_fixture() as profile, rust_fixture(binary, "hold") as (endpoint, control):
            run(rscript, str(consumer), str(library), "docs" if docs else "no-docs", cwd=variant, timeout=90,
                env=dict(os.environ, R_STREAM_PROFILE=profile, R_STREAM_VECTORS=str(VECTORS),
                         R_STREAM_HTTP=endpoint, R_STREAM_CONTROL=control))
        with rust_fixture(binary, "ok") as (endpoint, _):
            samples = [sample for sample in re.findall(r"```r\n(.*?)```", (sdk / "README.md").read_text(encoding="utf-8"), re.S)
                       if "stream$next_item()" in sample]
            if not samples:
                raise RuntimeError(f"no generated R streaming sample in {sdk / 'README.md'}")
            for index, sample in enumerate(samples):
                path = variant / f"sample-{index}.R"
                path.write_text(sample, encoding="utf-8", newline="\n")
                run(rscript, str(path), cwd=variant, timeout=30,
                    env=dict(os.environ, R_LIBS=str(library), STREAMS_ENDPOINT=endpoint, STREAMS_TOKEN="stream-token"))
