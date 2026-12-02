"""Qualify installed Java and Kotlin SDKs over the shared response-stream profile."""
from collections import Counter
from contextlib import contextmanager
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import socket
import threading
import time
import xml.etree.ElementTree as ET
import zlib

from sdk_test_support import ROOT, run

VECTORS = ROOT / "tests/conformance/response-stream.json"
MEDIA = "text/event-stream; charset=utf-8; crucible-stream=1"
ITEM = b'data: {"ready":"first"}\n\n'
COMPLETE = b"event: crucible.complete\ndata: {}\n\n"
OPEN_ERROR = b'{"__type":"ValidationError","message":"opening","reason":"broken"}'
LATE = b'event: crucible.error\ndata: {"type":"HeaderFailure","status":409,"error":{"message":"late","reason":"broken"}}\n\n'
LATE_MALFORMED = b'event: crucible.error\ndata: {"type":"HeaderFailure","status":409,"error":{"message":"late"}}\n\n'
BOUNDARY = b'data: {"ready":"' + b"x" * (256 - len(b'data: {"ready":""}\r\n\r')) + b'"}\r\n\r'
ACCEPT = "text/event-stream; q=1"
ENCODING = "identity;q=1"


@contextmanager
def fixture(signals, language):
    vectors = {case["name"]: case for case in json.loads(VECTORS.read_text(encoding="utf-8"))["cases"]}
    observed = Counter()
    held = {"early-close", "blocked-close", "deadline", "opening-cancel", "opening-error-cancel"}
    if language == "java":
        held.update({"opening-interrupted-race", "opening-error-timeout"})
    else:
        held.update({"collector-close", "take-one", "queued-close", "queued-deadline",
                     "queued-owner-cancel", "receive-rejected"})
    released = {name: threading.Event() for name in held}
    failures = []
    gzip_body = gzip.compress(OPEN_ERROR)
    deflate_body = zlib.compress(OPEN_ERROR)
    compressed = {
        "gzip": (gzip_body, "GZip"),
        "options-gzip": (gzip_body, "gzip"),
        "gzip-concat": (gzip.compress(OPEN_ERROR[:30]) + gzip.compress(OPEN_ERROR[30:]) + b"\x00\x00", "gzip"),
        "gzip-expanded-limit": (gzip.compress(OPEN_ERROR.ljust(257)), "gzip"),
        "gzip-wire-limit": (gzip_body.ljust(257, b"\x00"), "gzip"),
        "gzip-truncated": (gzip_body[:-1], "gzip"),
        "gzip-truncated-member": (gzip_body + b"\x1f\x8b", "gzip"),
        "gzip-corrupt": (gzip_body[:-8] + bytes([gzip_body[-8] ^ 1]) + gzip_body[-7:], "gzip"),
        "gzip-stored": (gzip.compress(OPEN_ERROR, compresslevel=0), "gzip"),
        "gzip-dynamic": (gzip.compress(OPEN_ERROR[:-1] + b',"extra":"' + b'different repeated words ' * 100 + b'"}'), "gzip"),
        "deflate": (deflate_body, "deflate"),
        "deflate-corrupt": (deflate_body[:-1] + bytes([deflate_body[-1] ^ 1]), "deflate"),
    }
    extras = {
        "multi", "late", "bad-profile", "opening", "opening-unknown",
        "retry-opening", "retry-opening-io", "unsafe-opening", "duplicate-key", "depth",
        "opening-depth", "late-malformed", "crlf-over-limit", "bare-cr-at-limit", "crlf-at-limit",
        "encoded-success", "bound-headers", "stream-defaults", "quoted-profile", "transport-failure",
        "heartbeat-crlf-over-limit", "control-without-data",
    } | set(compressed) | held
    if language == "java":
        extras.update({"retry-blocked-token", "retry-after-overflow", "escaped-profile",
                       "unterminated-profile", "invalid-quoted-profile"})
    else:
        compressed["plugin-gzip"] = compressed["gzip"]
        compressed["plugin-wire-limit"] = compressed["gzip-wire-limit"]
        extras.update({"plugin-gzip", "plugin-wire-limit", "opening-document-depth",
                       "slow-opening-telemetry", "slow-failed-telemetry"})

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_POST(self):
            self.serve_stream()

        def do_GET(self):
            self.serve_stream()

        def do_OPTIONS(self):
            self.serve_stream()

        def log_message(self, *_args):
            pass

        def serve_stream(self):
            case = self.headers.get("x-case")
            try:
                assert case in vectors or case in extras, case
                observed[case] += 1
                path = {"bound-headers": "/header-events", "options-gzip": "/options-events"}.get(case, "/events")
                assert self.path == path, self.path
                assert self.headers.get("Authorization") == "Bearer token"
                assert self.headers.get("Accept") == (ACCEPT if case == "bound-headers" else "text/event-stream")
                assert self.headers.get("Accept-Encoding") == (ENCODING if case == "bound-headers" else "identity")
                if case == "stream-defaults":
                    assert self.headers.get("x-stream-signature") == "text/event-stream|identity"
                if case in {"multi", "unsafe-opening"}:
                    assert self.command == "POST"
                    assert json.loads(self.rfile.read(int(self.headers["Content-Length"]))) == {"topic": "consumer"}
                elif case == "options-gzip":
                    assert self.command == "OPTIONS"
                else:
                    assert self.command == "GET"
                if case in released:
                    self.hold(case)
                elif case in vectors:
                    vector = vectors[case]
                    body = bytes.fromhex(vector["hex"]) if "hex" in vector else vector["wire"].encode()
                    self.reply(200, body, MEDIA)
                elif case in compressed:
                    body, encoding = compressed[case]
                    self.reply(503, body, "application/json", identity="WorkFailed", encoding=encoding)
                elif case in {"opening", "opening-unknown", "slow-failed-telemetry"}:
                    identity = "FutureError" if case == "opening-unknown" else "WorkFailed"
                    self.reply(503, OPEN_ERROR, "application/json", identity=identity)
                elif case == "opening-depth":
                    body = b'{"detail":' + b"[" * 4096 + b"0" + b"]" * 4096 + b"}"
                    self.reply(503, body, "application/json", identity="WorkFailed")
                elif case == "opening-document-depth":
                    body = b"[" * 4096 + b"0" + b"]" * 4096
                    self.reply(421, body, "application/json", identity="DocumentFailure")
                elif case == "unsafe-opening":
                    self.reply(503, OPEN_ERROR, "application/json", identity="WorkFailed")
                elif case == "bad-profile":
                    self.reply(200, COMPLETE, "text/event-stream; crucible-stream=2")
                elif case == "encoded-success":
                    self.reply(200, gzip.compress(COMPLETE), MEDIA, encoding="gzip")
                elif case in {"bound-headers", "stream-defaults", "slow-opening-telemetry"}:
                    self.reply(200, ITEM + COMPLETE, MEDIA)
                elif case == "quoted-profile":
                    self.reply(200, ITEM + COMPLETE, 'text/event-stream; note="a;b"; charset="UTF-8"; crucible-stream="1"')
                elif case == "escaped-profile":
                    self.reply(200, ITEM + COMPLETE, r'text/event-stream; charset="UT\F-8"; crucible-stream="1"')
                elif case == "unterminated-profile":
                    self.reply(200, COMPLETE, 'text/event-stream; crucible-stream=1; note="unterminated')
                elif case == "invalid-quoted-profile":
                    self.reply(200, COMPLETE, 'text/event-stream; crucible-stream=1; note="a"junk')
                elif case == "duplicate-key":
                    self.reply(200, b'data: {"future":{"name":1,"na\\u006de":2}}\n\n' + COMPLETE, MEDIA)
                elif case == "depth":
                    self.reply(200, b'data: {"future":' + b"[" * 300 + b"0" + b"]" * 300 + b"}\n\n" + COMPLETE, MEDIA)
                elif case == "control-without-data":
                    self.reply(200, b"event: crucible.complete\n\n" + COMPLETE, MEDIA)
                elif case == "retry-opening":
                    if observed[case] == 1:
                        self.reply(503, OPEN_ERROR, "application/json", identity="WorkFailed")
                    else:
                        self.reply(200, ITEM + COMPLETE, MEDIA)
                elif case == "retry-opening-io":
                    if observed[case] == 1:
                        if language == "java":
                            self.reply(503, OPEN_ERROR, "application/json", declared_length=len(OPEN_ERROR) + 1)
                        else:
                            self.send_response(503)
                            self.send_header("Content-Type", "application/json")
                            self.send_header("Retry-After", "2")
                            self.send_header("Transfer-Encoding", "chunked")
                            self.end_headers()
                            self.wfile.write(b"invalid-chunk-size\r\n")
                            self.wfile.flush()
                            self.close_connection = True
                    else:
                        self.reply(200, ITEM + COMPLETE, MEDIA)
                elif case == "retry-blocked-token":
                    self.reply(503, OPEN_ERROR, "application/json", identity="WorkFailed")
                elif case == "retry-after-overflow":
                    if observed[case] == 1:
                        self.reply(503, OPEN_ERROR, "application/json", identity="WorkFailed", retry_after="1e2147483647")
                    else:
                        self.reply(200, ITEM + COMPLETE, MEDIA)
                elif case == "transport-failure":
                    self.broken_transport()
                elif case == "late":
                    self.reply(200, ITEM + LATE, MEDIA)
                elif case == "late-malformed":
                    self.reply(200, ITEM + LATE_MALFORMED, MEDIA)
                elif case == "crlf-over-limit":
                    self.reply(200, BOUNDARY + b"\n" + COMPLETE, MEDIA)
                elif case == "heartbeat-crlf-over-limit":
                    self.reply(200, b":" + b"x" * 253 + b"\n\r\n" + COMPLETE, MEDIA)
                elif case == "bare-cr-at-limit":
                    self.reply(200, BOUNDARY + COMPLETE, MEDIA)
                elif case == "crlf-at-limit":
                    self.reply(200, BOUNDARY.replace(b"xx", b"x", 1) + b"\n" + COMPLETE, MEDIA)
                elif case == "multi":
                    self.reply(200, ITEM + b'data: {"ready":"second"}\n\n' + COMPLETE, MEDIA)
            except Exception as error:
                failures.append(error)
                self.close_connection = True

        def reply(self, status, body, content_type, *, identity=None, encoding=None, declared_length=None, retry_after=None):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body) if declared_length is None else declared_length))
            self.send_header("X-Request-Id", "fixture")
            self.send_header("X-Reason", "header-spoof")
            if identity:
                self.send_header("X-Crucible-Error", identity)
            if encoding:
                self.send_header("Content-Encoding", encoding)
            if retry_after:
                self.send_header("Retry-After", retry_after)
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(body)
            self.close_connection = True

        def broken_transport(self):
            self.send_response(200)
            self.send_header("Content-Type", MEDIA)
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            self.wfile.write(f"{len(ITEM):x}\r\n".encode() + ITEM + b"\r\n")
            self.wfile.flush()
            deadline = time.monotonic() + 4
            signal = signals / "transport-failure-item"
            while not signal.exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            assert signal.exists(), "consumer did not receive the first item"
            self.wfile.write(b"10\r\nx")
            self.wfile.flush()
            self.close_connection = True

        def hold(self, case):
            if case != "opening-cancel":
                opening_error = case.startswith("opening-error-")
                self.send_response(503 if opening_error else 200)
                self.send_header("Content-Type", "application/json" if opening_error else MEDIA)
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()
                if case not in {"early-close", "opening-interrupted-race"}:
                    # CR dispatches immediately without waiting for a possible LF.
                    frame = b"{" if opening_error else ITEM.replace(b"\n", b"\r")
                    self.wfile.write(f"{len(frame):x}\r\n".encode() + frame + b"\r\n")
                    self.wfile.flush()
            (signals / (case + "-started")).touch()
            try:
                self.connection.settimeout(8)
                assert self.connection.recv(1) == b"", case
            except ConnectionResetError:
                pass
            except socket.timeout as error:
                raise AssertionError(f"{case} left its socket open") from error
            released[case].set()
            (signals / (case + "-closed")).touch()
            self.close_connection = True

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
        assert all(event.wait(9) for event in released.values()), released
        assert not failures, failures
        expected = Counter(set(vectors) | extras)
        expected["retry-opening"] = 2
        expected["retry-opening-io"] = 2
        if language == "java":
            expected["retry-after-overflow"] = 2
        assert observed == expected, observed
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


def qualify_streaming(language, output):
    package = output / "stream-sdk"
    artifact = f"streams-{language}"
    version = "0.0.0-test"
    model = output / "stream-model"
    shutil.copytree(ROOT / "tests/consumers/rust-stream-client/model", model)
    source_model = model / "model.cru"
    source = source_model.read_text(encoding="utf-8")
    source = source.replace("operations [Watch, Publish, Read]",
                            "operations [Watch, Publish, Read, BoundHeaders, TokenPublish, OptionsWatch, EncodePublish]")
    source = source.replace("DefaultEmptyReason]", "DefaultEmptyReason, DocumentFailure]")
    source_model.write_text(source + """
readonly operation BoundHeaders {
    http GET "/header-events"
    input {
        @header("Accept") accepted: string
        @header("Accept-Encoding") encoding: string
    }
    output stream Progress
}

operation TokenPublish {
    http POST "/token-events"
    input {
        @token
        token?: string
    }
    output stream Progress
}

readonly operation OptionsWatch {
    http OPTIONS "/options-events"
    output stream Progress
}

operation EncodePublish {
    http POST "/encode-events"
    input { items: EncodingItems }
    output stream Progress
}

list EncodingItems: string

error DocumentFailure {
    status 421
    @payload
    value: document
}
""", encoding="utf-8")
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", language,
        str(model), "--out", str(package), "--group-id", "example", "--artifact-id", artifact,
        "--package-name", "example.streams", "--package-version", version)
    maven = os.environ.get("MAVEN", "mvn")
    repo = "-Dmaven.repo.local=" + str(ROOT / "target/maven-repo")
    run(maven, "-q", repo, "install", "dependency:copy-dependencies", cwd=package)
    jar = next((package / "target").glob(f"{artifact}-{version}.jar"))
    classpath = os.pathsep.join([str(jar), str(package / "target/dependency/*")])
    test = ROOT / f"crates/crucible-codegen-{language}/tests"
    # Compile a consumer outside the SDK source tree, against its packaged artifact.
    consumer = output / "stream-consumer"
    consumer.mkdir()
    if language == "java":
        run("javac", "--release", "17", "-encoding", "UTF-8", "-Xlint:all", "-Werror", "-d", str(consumer), "-cp", classpath,
            str(test / "StreamingTest.java"))
        classpath = os.pathsep.join([str(consumer), classpath])
        main = "qualification.StreamingTest"
    else:
        source = consumer / "src/main/kotlin"
        source.mkdir(parents=True)
        shutil.copyfile(test / "StreamingTest.kt", source / "StreamingTest.kt")
        ns = "{http://maven.apache.org/POM/4.0.0}"
        ET.register_namespace("", ns[1:-1])
        pom = ET.parse(package / "pom.xml")
        project = pom.getroot()
        project.find(ns + "artifactId").text = "kotlin-stream-consumer"
        project.find(".//" + ns + "sourceDirectory").text = "src/main/kotlin"
        dependencies = project.find(ns + "dependencies")
        ktor_version = next(entry.findtext(ns + "version") for entry in dependencies
                            if entry.findtext(ns + "artifactId") == "ktor-client-cio-jvm")
        for entry in list(dependencies):
            dependencies.remove(entry)
        for group_id, artifact_id, dependency_version in [
                ("example", artifact, version), ("io.ktor", "ktor-client-encoding-jvm", ktor_version)]:
            dependency = ET.SubElement(dependencies, ns + "dependency")
            for key, value in [("groupId", group_id), ("artifactId", artifact_id), ("version", dependency_version)]:
                ET.SubElement(dependency, ns + key).text = value
        pom.write(consumer / "pom.xml", encoding="utf-8", xml_declaration=True)
        run(maven, "-q", repo, "package", "dependency:copy-dependencies", cwd=consumer)
        legacy = output / "legacy-config-consumer"
        old_source = legacy / "src/main/kotlin"
        old_source.mkdir(parents=True)
        for name in ("LegacyClientConfig.kt", "LegacyConfigCaller.kt"):
            shutil.copyfile(test / name, old_source / name)
        project.find(ns + "artifactId").text = "legacy-config-consumer"
        pom.write(legacy / "pom.xml", encoding="utf-8", xml_declaration=True)
        run(maven, "-q", repo, "package", cwd=legacy)
        # Load only the already-compiled caller with the current SDK at runtime.
        caller = Path("target/classes/qualification/LegacyConfigCaller.class")
        shutil.copyfile(legacy / caller, consumer / caller)
        classpath = os.pathsep.join([str(consumer / "target/classes"), str(consumer / "target/dependency/*")])
        main = "qualification.StreamingTestKt"
    signals = consumer / "signals"
    signals.mkdir()
    with fixture(signals, language) as endpoint:
        run("java", "-cp", classpath, main, endpoint, str(VECTORS), str(signals), cwd=consumer)
