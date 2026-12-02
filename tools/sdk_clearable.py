"""Shared wire assertions for the clearable native SDK consumers."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import threading

from sdk_cru_packages import add_operations, copy_package
from sdk_test_support import ROOT


def model(output):
    """Generate one SDK for both the document member and JSON payload fixtures."""
    package = copy_package("clearable-json-payload", Path(output) / "clearable-model")
    source = (ROOT / "tests/models/clearable/notes.cru").read_text(encoding="utf-8")
    update = source.split("operation Update {", 1)[1].split("operation UpdateResource", 1)[0]
    (package / "update.cru").write_text("operation Update {" + update, encoding="utf-8")
    add_operations(package, "Update")
    return package


@contextmanager
def endpoint():
    vectors = json.loads((ROOT / "tests/conformance/clearable-serialization.json").read_text(encoding="utf-8"))
    expected = [(case["id"], "PATCH", "/notes", case["expect"]["json"]) for case in vectors["cases"]]
    expected += [("optional-sibling", "PATCH", "/notes", '{"other":"keep"}')]
    for path, value in [("/document", '{"name":"set"}'), ("/structure", '{"name":"set"}'),
                        ("/union", '{"text":"set"}')]:
        expected.extend((f"{path}-{state}", "PUT", path, body)
                        for state, body in [("absent", ""), ("null", "null"), ("value", value)])
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def record(self):
            body = self.rfile.read(int(self.headers.get("Content-Length", "0"))).decode("utf-8")
            requests.append((self.command, self.path, body, self.headers.get("Content-Type")))
            self.send_response(200)
            self.send_header("Content-Length", "0")
            self.end_headers()

        do_PATCH = record
        do_PUT = record

        def log_message(self, *_args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            worker.join()
    if len(requests) != len(expected):
        raise AssertionError(f"Expected {len(expected)} requests, got {requests!r}")
    for (label, method, path, body), (actual_method, actual_path, actual_body, content_type) in zip(expected, requests):
        if ((actual_method, actual_path) != (method, path)
                or bool(actual_body) != bool(body)
                or (body and json.loads(actual_body) != json.loads(body))):
            raise AssertionError(f"{label}: wanted {method} {path} {body!r}, got {actual_method} {actual_path} {actual_body!r}")
        if body and (not content_type or content_type.split(";", 1)[0] != "application/json"):
            raise AssertionError(f"{label}: expected application/json, got {content_type!r}")
