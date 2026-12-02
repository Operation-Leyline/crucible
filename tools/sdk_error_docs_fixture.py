"""Serve the shared error-documentation oracle to installed native consumers."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import threading

from sdk_test_support import ROOT, version_header_model


def required_document_model(output):
    """Extend the installed Dart and Swift consumers' model with required documents."""
    model = version_header_model(output)
    service = model / "service.cru"
    source = service.read_text(encoding="utf-8").replace(
        "BlobPayloadError, DocumentPayloadError]",
        "BlobPayloadError, DocumentPayloadError, RequiredDocumentError]", 1)
    service.write_text(source + """

error RequiredDocumentError {
    status 426
    @errorReason
    @header("X-Error-Reason")
    reason?: Reason
    data: document
    details?: DocumentDetails
    fallback: document = "default"
    nullDefault: document = null
}

structure DocumentDetails {
    data: document
}
""", encoding="utf-8")
    return model


@contextmanager
def error_docs_fixture(output, *, root=None, required_document=False, extra_cases=()):
    root = ROOT if root is None else root
    cases = json.loads((root / "tests/conformance/error-docs.json").read_text(encoding="utf-8"))["cases"]
    # These extend the shared oracle without deriving expected URLs from a runtime.
    cases += [
        dict(name="nul-prefix-future", status=403, identity="Denied",
             body='{"message":"denied","detail":"access/needed\\u0000future"}',
             header=None, docUrl="https://docs.example.test/errors/Denied", typed=None),
        dict(name="body-identity", status=403, identity=None,
             body='{"__type":"Denied","message":"denied","detail":"access/needed"}',
             header=None, docUrl="https://docs.example.test/errors/Denied/reason-access%2Fneeded", typed=True),
        dict(name="malformed-default", status=419, identity="DefaultReason",
             body='{"message":123}', header=None,
             docUrl="https://docs.example.test/errors/DefaultReason", typed=False),
        dict(name="malformed-json-known", status=403, identity="Denied", body="{invalid",
             header=None, docUrl="https://docs.example.test/errors/Denied", typed=False),
        dict(name="malformed-json-unknown", status=403, identity="FutureError", body="{invalid",
             header=None, docUrl=None, typed=False),
    ]
    if required_document:
        code_url = "https://docs.example.test/errors/RequiredDocumentError"
        cases += [
            dict(name=f"required-document-{name}", status=426, identity="RequiredDocumentError",
                 body=body, header="access/needed", typed=typed,
                 docUrl=code_url + ("/reason-access%2Fneeded" if typed else ""))
            for name, body, typed in [
                ("missing", "{}", False),
                ("nested-missing", '{"data":null,"details":{}}', False),
                ("null", '{"data":null,"fallback":null}', True),
                ("value", '{"data":{"sent":true}}', True),
            ]
        ]
    cases.extend(extra_cases)
    oracle = Path(output) / "error-docs-cases.json"
    oracle.write_text(json.dumps(dict(cases=cases), ensure_ascii=False), encoding="utf-8")
    failures = []
    completed = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            try:
                if self.path != "/inspect":
                    raise AssertionError(f"unexpected request path: {self.path}")
                assert self.headers.get("Example-Version") == "1"
                assert self.headers.get("Crucible-Version") is None
                case = cases[len(completed)]
                completed.append(case["name"])
                body = case["body"].encode("utf-8")
                self.send_response(case["status"])
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Content-Type", "application/json")
                if case["identity"] is not None:
                    self.send_header("X-Crucible-Error", case["identity"])
                if case["header"] is not None:
                    self.send_header("X-Error-Reason", case["header"])
                if case.get("labelsHeader") is not None:
                    self.send_header("X-Labels", case["labelsHeader"])
                self.end_headers()
                self.wfile.write(body)
            except Exception as error:
                failures.append(error)

        def parse_request(self):
            # Reject before dispatch so every method but GET (HEAD, CONNECT, an invented one) fails
            # the run rather than getting the server's default answer; send_error omits a HEAD body.
            if not super().parse_request():
                return False
            if self.command == "GET":
                return True
            self.send_error(405)
            return False

        def send_error(self, code, message=None, explain=None):
            if code >= 400:
                failures.append(AssertionError(f"rejected HTTP request ({code}): {self.requestline!r}"))
            super().send_error(code, message, explain)

        def log_message(self, *_args):
            pass

    server = ThreadingHTTPServer((os.environ.get("SDK_HTTP_BIND", "127.0.0.1"), 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://{os.environ.get('SDK_HTTP_HOST', '127.0.0.1')}:{server.server_port}", oracle
        if failures:
            raise AssertionError(f"error-documentation HTTP fixture failed: {failures}")
        if len(completed) != len(cases):
            raise AssertionError(f"expected {len(cases)} requests, got {len(completed)}")
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=10)
        if thread.is_alive():
            raise AssertionError("error-documentation fixture did not stop")
