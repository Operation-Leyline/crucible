"""Qualify generated Ruby and PHP response streams over native loopback HTTP."""
from collections import Counter
from contextlib import contextmanager
import gzip
import json
import os
from pathlib import Path
import shutil
import socket
import socketserver
import subprocess
import threading
import zlib

from sdk_test_support import ROOT, run

PROFILE = b"text/event-stream; charset=utf-8; crucible-stream=1"
INVALID_PROFILES = {
    "bad-profile": b"text/event-stream",
    "duplicate-profile": PROFILE + b"; crucible-stream=1",
    "unsupported-charset": b"text/event-stream; charset=iso-8859-1; crucible-stream=1",
    "malformed-profile": PROFILE + b"; unexpected",
}
ITEM = b'data: {"ready":"first"}\n\n'
COMPLETE = b'event: crucible.complete\ndata: {}\n\n'
VECTORS = ROOT / "tests/conformance/response-stream.json"
HELD = {"close-before", "block-exit-before", "cancel-before", "cancel-idle", "close-mid", "cancel-mid", "deadline"}
GZIP_ERRORS = {"gzip", "gzip-members", "gzip-padding", "gzip-partial-header", "gzip-truncated-member", "oversized-error"}
DEFLATE_ERRORS = {"deflate", "raw-deflate", "deflate-trailing", "raw-deflate-trailing"}
OPENING_ERRORS = GZIP_ERRORS | DEFLATE_ERRORS | {"opening", "oversized-wire-error", "oversized-payload"}
RETRIED = {"retry", "retry-truncated-opening", "retry-throttle-header"}
POSTS = {"post", "unsafe-oversized", "retry-throttle-header"}


@contextmanager
def server():
    cases = {case["name"]: case for case in json.loads(VECTORS.read_text(encoding="utf-8"))["cases"]}
    counts = Counter()
    closed = set()
    faults = []
    lock = threading.Lock()
    idle_cancelled = threading.Event()

    class Handler(socketserver.StreamRequestHandler):
        def handle(self):
            try:
                self.respond()
            except (BrokenPipeError, ConnectionResetError):
                # A rejected profile or bounded body may close while bytes are written.
                pass
            except Exception as error:
                with lock:
                    faults.append(error)

        def respond(self):
            self.connection.settimeout(5)
            method, path, _ = self.rfile.readline().split()
            headers = {}
            while (line := self.rfile.readline()) not in (b"\r\n", b""):
                key, value = line.split(b":", 1)
                headers[key.lower()] = value.strip()
            body = self.rfile.read(int(headers.get(b"content-length", b"0")))
            if path == b"/cancel-idle-observed":
                if not idle_cancelled.wait(5):
                    raise AssertionError("cancellation left the idle connection open")
                self.connection.sendall(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                return
            _, raw_name, route = path.split(b"/")
            name = raw_name.decode()
            accept = b"text/event-stream; crucible-stream=1" if name == "post" else b"text/event-stream"
            if route != b"events" or headers.get(b"authorization") != b"Bearer test-token" or headers.get(b"x-fixture") != b"yes" or headers.get(b"accept") != accept:
                raise AssertionError((route, headers))
            if headers.get(b"accept-encoding") != b"identity":
                raise AssertionError((name, headers.get(b"accept-encoding")))
            if name in POSTS and (method != b"POST" or json.loads(body) != {"topic": "test"}):
                raise AssertionError((method, body))
            if name not in POSTS and method != b"GET":
                raise AssertionError((name, method))
            with lock:
                counts[name] += 1
                attempt = counts[name]

            status, content_type, extra = 200, PROFILE, b""
            wire = ITEM + COMPLETE
            if name in cases:
                case = cases[name]
                wire = case["wire"].encode("utf-8") if "wire" in case else bytes.fromhex(case["hex"])
            elif name in OPENING_ERRORS or (name == "retry" and attempt == 1):
                status, content_type = 503, b"application/json"
                # The HTTP identity must outrank a legacy body discriminator.
                wire = b'{"__type":"ValidationError","message":"open failed","reason":"broken"}'
                extra = b"X-Crucible-Error: WorkFailed\r\n"
                if name in GZIP_ERRORS or name == "retry":
                    extra += b"Content-Encoding: gzip\r\n"
                    if name == "oversized-error":
                        wire += b" " * 4096
                    if name == "gzip-members":
                        wire = gzip.compress(wire[:22]) + gzip.compress(b"") * 64 + gzip.compress(wire[22:])
                    else:
                        wire = gzip.compress(wire)
                    if name == "gzip-padding":
                        wire += b"\x00\x00"
                    if name == "gzip-partial-header":
                        wire += b"\x1f"
                    if name == "gzip-truncated-member":
                        wire += gzip.compress(b" ")[:-4]
                    if name == "oversized-error" and not len(wire) < 256 < len(gzip.decompress(wire)):
                        raise AssertionError("oversized error must exceed the limit only after inflation")
                elif name in DEFLATE_ERRORS:
                    extra += b"Content-Encoding: deflate\r\n"
                    if name.startswith("raw-"):
                        compressor = zlib.compressobj(wbits=-15)
                        wire = compressor.compress(wire) + compressor.flush()
                    else:
                        wire = zlib.compress(wire)
                    if name.endswith("-trailing"):
                        wire += b"garbage"
                elif name == "oversized-wire-error":
                    wire = wire.ljust(257)
                elif name == "oversized-payload":
                    status, content_type = 451, b"application/octet-stream"
                    extra, wire = b"X-Crucible-Error: BlobFailure\r\n", b"b" * 257
            elif name == "unsafe-oversized" or (name == "retry-throttle-header" and attempt == 1):
                status, content_type = 429, b"application/json"
                wire = b'{"__type":"UnrelatedError","message":"open failed"}'.ljust(257)
                if name == "retry-throttle-header":
                    extra = b"X-Crucible-Error: Throttled\r\n"
            elif name in {"retry-truncated-opening", "retry-after-truncated-opening"} and attempt == 1:
                status, content_type, wire = 400, b"application/json", b'{"message": "partial'
                if name == "retry-after-truncated-opening":
                    extra = b"Retry-After: 60\r\n"
            elif name == "post":
                wire = ITEM + b'data: {"update":{"text":"second"}}\n\n' + COMPLETE
            elif name == "late":
                wire = ITEM + b'event: crucible.error\ndata: {"type":"HeaderFailure","status":409,"error":{"message":"late","reason":"broken"}}\n\n'
                extra = b"X-Reason: wrong\r\n"
            elif name == "late-invalid-field":
                wire = b'event: crucible.error\ndata: {"type":"HeaderFailure","status":409,"error":{"message":"late","reason":false}}\n\n'
            elif name in INVALID_PROFILES:
                content_type = INVALID_PROFILES[name]
            elif name == "quoted-profile":
                content_type += b'; note="a;\\"b"'
            elif name == "duplicate-json":
                wire = b'data: {"ready":"one","ready":"two"}\n\n' + COMPLETE
            elif name == "encoded-success":
                extra = b"Content-Encoding: gzip\r\n"
                wire = gzip.compress(wire)
            elif name == "interrupted":
                wire = ITEM
            elif name in {"crlf-over-limit", "cr-at-limit", "terminal-cr-at-limit"}:
                if name == "terminal-cr-at-limit":
                    # Put the lone CR at the bytes limit with no following byte.
                    terminal = COMPLETE.replace(b"\n", b"\r")
                    wire = b":" + b"x" * (254 - len(terminal)) + b"\r" + terminal
                else:
                    prefix = b'data: {"ready":"'
                    ending = b'"}\r\r' if name == "cr-at-limit" else b'"}\r\n\r\n'
                    size = 256 if name == "cr-at-limit" else 257
                    wire = prefix + b"x" * (size - len(prefix) - len(ending)) + ending + COMPLETE
            elif name in {"large-set", "duplicate-set"}:
                labels = [str(i) for i in range(20000)] if name == "large-set" else ["repeated", "repeated"]
                wire = b"data: " + json.dumps({"update": {"text": "set", "labels": labels}}).encode() + b"\n\n" + COMPLETE
            elif name == "large-document":
                # The set has one document, an array of 400,000 numbers.
                document = b"[" + b"0," * 399_999 + b"0]"
                wire = b'data: {"update":{"text":"document","documents":[' + document + b"]}}\n\n" + COMPLETE
            elif name in {"cancel-buffered", "deadline-buffered"}:
                wire = ITEM + b'data: "\xff"\n\n'
            elif name in HELD:
                # The server never sends the terminal. Its observed FIN proves
                # the client released the response before the fallback timeout.
                wire = ITEM.replace(b"\n", b"\r")

            held = name in HELD
            truncated = name in {"interrupted", "interrupted-after-terminal"} or (
                name in {"retry-truncated-opening", "retry-after-truncated-opening"} and attempt == 1
            )
            length = len(wire) + (100 if held or truncated else 0)
            self.connection.sendall(
                f"HTTP/1.1 {status} Fixture\r\nContent-Length: {length}\r\n".encode()
                + b"Connection: close\r\nX-Request-Id: fixture\r\nContent-Type: " + content_type + b"\r\n" + extra + b"\r\n"
            )
            if name in cases:
                self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                for byte in wire:
                    self.connection.sendall(bytes((byte,)))
            else:
                self.connection.sendall(wire)
            if held:
                try:
                    if self.connection.recv(1):
                        raise AssertionError(f"unexpected data after {name} request")
                except ConnectionResetError:
                    pass
                except TimeoutError:
                    raise AssertionError(f"{name} left its HTTP connection open") from None
                with lock:
                    closed.add(name)
                if name == "cancel-idle":
                    idle_cancelled.set()

    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler) as http:
        http.daemon_threads = False
        worker = threading.Thread(target=http.serve_forever, daemon=True)
        worker.start()
        try:
            yield f"http://127.0.0.1:{http.server_address[1]}"
        finally:
            http.shutdown()
            worker.join()
    if faults:
        raise ExceptionGroup("stream fixture failures", faults)
    once = set(cases) | HELD | OPENING_ERRORS | INVALID_PROFILES.keys() | {
        "post", "late", "late-invalid-field", "duplicate-json", "interrupted", "interrupted-after-terminal", "quoted-profile",
        "encoded-success", "custom", "unsafe-oversized", "crlf-over-limit", "cr-at-limit",
        "terminal-cr-at-limit", "large-set", "duplicate-set", "large-document", "cancel-buffered", "deadline-buffered",
        "retry-after-truncated-opening",
    }
    expected = Counter({**dict.fromkeys(once, 1), **dict.fromkeys(RETRIED, 2)})
    if counts != expected:
        raise AssertionError(f"unexpected HTTP counts, extra {counts - expected}, missing {expected - counts}")
    if closed != HELD:
        raise AssertionError(f"missing observed socket closure: {closed}")


def qualification_model(output):
    model = output / "stream-model"
    shutil.copytree(ROOT / "tests/consumers/rust-stream-client/model", model, dirs_exist_ok=True)
    path = model / "model.cru"
    source = path.read_text(encoding="utf-8")
    for old, new in [
        ("errors [ValidationError,", "errors [Throttled, BlobFailure, ValidationError,"),
        ("    text: string { length 1..64 }", "    text: string { length 1..64 }\n    labels?: Labels\n    documents?: Documents"),
        ("    input { topic: string { length 1..64 } }", """    input {
        topic: string { length 1..64 }
        @header("Accept")
        accept?: string
    }"""),
    ]:
        if source.count(old) != 1:
            raise AssertionError(f"expected exactly one {old!r} in the shared stream model")
        source = source.replace(old, new)
    path.write_text(source + """
list Labels: string { unique }
list Documents: document { unique }

error Throttled {
    status 429
    retryable throttling
    message: string
}
error BlobFailure {
    status 451
    @payload
    value: blob
}
""", encoding="utf-8")
    return model


def qualify(language, output):
    package = output / f"{language}-streams"
    model = qualification_model(output)
    if language == "ruby":
        options = ("--package-name", "streams_client", "--module-name", "Streams")
        runtime = os.environ.get("RUBY", "ruby")
        arguments = ()
        test = ROOT / "crates/crucible-codegen-ruby/tests/streaming.rb"
    else:
        options = ("--package-name", "example/streams", "--namespace", "Streams")
        runtime = os.environ.get("PHP", "php")
        arguments = ("-d", "memory_limit=128M")
        test = ROOT / "crates/crucible-codegen-php/tests/streaming.php"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", language,
        str(model), "--out", str(package), *options)
    test_env = dict(os.environ)
    if language == "ruby":
        gem = (runtime, "-rrubygems/gem_runner", "-e", "Gem::GemRunner.new.run(ARGV)", "--")
        run(*gem, "build", "streams_client.gemspec", cwd=package)
        installed = output / "ruby-stream-gems"
        gem_path = subprocess.check_output(
            [runtime, "-r", "rubygems", "-e", "puts Gem.path.join(File::PATH_SEPARATOR)"], text=True
        ).strip()
        test_env.update(GEM_HOME=str(installed), GEM_PATH=os.pathsep.join([str(installed), gem_path]))
        run(*gem, "install", "--no-document", str(package / "streams_client-0.0.0.gem"), env=test_env)
    else:
        phar = os.environ.get("COMPOSER_PHAR")
        composer = (runtime, phar) if phar else ("composer",)
        run(*composer, "install", "--no-interaction", "--no-progress", "--no-plugins", "--no-scripts", cwd=package)
    with server() as endpoint:
        run(runtime, *arguments, str(test), timeout=45, env=dict(test_env,
            CRUCIBLE_STREAM_TEST_ENDPOINT=endpoint, CRUCIBLE_STREAM_VECTORS=str(VECTORS),
            CRUCIBLE_STREAM_PACKAGE=str(package)))


if __name__ == "__main__":
    import argparse
    import tempfile

    parser = argparse.ArgumentParser()
    parser.add_argument("language", choices=("ruby", "php"))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix=f"crucible-{args.language}-stream-") as output:
        qualify(args.language, Path(output))
