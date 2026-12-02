"""Exercise the Dart/Swift qualification HTTP fixtures without native toolchains."""
from http.client import HTTPConnection, RemoteDisconnected
import importlib.util
import json
import os
from pathlib import Path
import socket
import tempfile
import unittest
from unittest.mock import patch
from urllib.parse import urlsplit


class ErrorDocumentationFixtures(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="crucible-error-docs-fixtures-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        directory = self.root / "tests/conformance"
        directory.mkdir(parents=True)
        (directory / "error-docs.json").write_text(json.dumps({"cases": [dict(
            name="one", status=403, identity="Denied", body="{}", header=None,
            docUrl="https://docs.example.test/errors/Denied", typed=False), dict(
            name="two", status=400, identity=None, body='{"__type":"Denied"}', header="access/needed",
            docUrl="https://docs.example.test/errors/Denied/reason-access%2Fneeded", typed=True)]}),
            encoding="utf-8")
        environment = patch.dict(os.environ, SDK_HTTP_BIND="127.0.0.1", SDK_HTTP_HOST="127.0.0.1")
        environment.start()
        self.addCleanup(environment.stop)

    def fixture(self, language):
        path = Path(__file__).with_name(f"test-{language}.py")
        spec = importlib.util.spec_from_file_location(f"error_docs_fixture_{language}", path)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        module.ROOT = self.root
        return module.error_documentation_fixture()

    def request(self, endpoint, method, path, index=0, headers=None):
        parsed = urlsplit(endpoint)
        connection = HTTPConnection(parsed.hostname, parsed.port, timeout=5)
        try:
            connection.request(method, path, headers={"x-case": str(index), "Example-Version": "1"} if headers is None else headers)
            response = connection.getresponse()
            return response.status, response.headers, response.read()
        except RemoteDisconnected:
            return None, None, None
        finally:
            connection.close()

    def raw_request(self, endpoint, request):
        parsed = urlsplit(endpoint)
        with socket.create_connection((parsed.hostname, parsed.port), timeout=5) as connection:
            connection.sendall(request)
            data = b""
            while chunk := connection.recv(65536):
                data += chunk
        return data

    def raw_head(self, endpoint):
        # http.client discards any HEAD body, so read the raw bytes the fixture wrote.
        host = urlsplit(endpoint).netloc
        data = self.raw_request(endpoint, f"HEAD /inspect HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n".encode())
        head, _separator, body = data.partition(b"\r\n\r\n")
        return int(head.split(b" ", 2)[1]), body

    def test_each_fixture_serves_the_shared_extensions(self):
        required = {"nul-prefix-future", "body-identity", "malformed-default",
                    "malformed-json-known", "malformed-json-unknown"}
        for language in ("dart", "swift"):
            with self.subTest(language=language):
                with self.fixture(language) as (cases, endpoint):
                    for index, case in enumerate(cases):
                        status, headers, body = self.request(endpoint, "GET", "/inspect", index)
                        self.assertEqual(status, case["status"], case["name"])
                        self.assertEqual(headers.get("X-Crucible-Error"), case["identity"], case["name"])
                        self.assertEqual(headers.get("X-Error-Reason"), case["header"], case["name"])
                        self.assertEqual(body, case["body"].encode("utf-8"), case["name"])
                self.assertTrue(required.issubset({case["name"] for case in cases}))

    def test_each_fixture_rejects_a_missing_release_header(self):
        for language in ("dart", "swift"):
            with self.subTest(language=language):
                with self.assertRaises(AssertionError):
                    with self.fixture(language) as (_cases, endpoint):
                        self.request(endpoint, "GET", "/inspect", headers={})

    def test_each_fixture_rejects_the_old_header(self):
        for language in ("dart", "swift"):
            with self.subTest(language=language):
                with self.assertRaises(AssertionError):
                    with self.fixture(language) as (_cases, endpoint):
                        self.request(endpoint, "GET", "/inspect", headers={"Crucible-Version": "1"})

    def test_each_fixture_rejects_the_wrong_path(self):
        for language in ("dart", "swift"):
            with self.subTest(language=language):
                with self.assertRaisesRegex(AssertionError, "unexpected request path: /wrong"):
                    with self.fixture(language) as (_cases, endpoint):
                        self.request(endpoint, "GET", "/wrong")

    def test_each_fixture_rejects_the_wrong_method(self):
        for language in ("dart", "swift"):
            with self.subTest(language=language):
                # Every GET case completes, so only the rejected method can fail the fixture.
                for method in ("POST", "HEAD", "TRACE", "BREW"):
                    with self.subTest(method=method):
                        with self.assertRaisesRegex(AssertionError, rf"rejected HTTP request \(405\): '{method} /inspect"):
                            with self.fixture(language) as (cases, endpoint):
                                for index, case in enumerate(cases):
                                    status = self.request(endpoint, "GET", "/inspect", index)[0]
                                    self.assertEqual(status, case["status"])
                                if method == "HEAD":
                                    status, body = self.raw_head(endpoint)
                                    self.assertEqual(body, b"", "a HEAD answer never carries a body")
                                else:
                                    status = self.request(endpoint, method, "/inspect")[0]
                                self.assertEqual(status, 405)

    def test_each_fixture_records_protocol_rejections(self):
        probes = (
            (b"GARBAGE\r\n\r\n", 400),
            (b"GET /inspect HTTP/2.0\r\n\r\n", 505),
            (b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n", 505),
        )
        for language in ("dart", "swift"):
            for request, status in probes:
                with self.subTest(language=language, request=request):
                    with self.assertRaisesRegex(AssertionError, rf"rejected HTTP request \({status}\)"):
                        with self.fixture(language) as (cases, endpoint):
                            for index, case in enumerate(cases):
                                self.assertEqual(self.request(endpoint, "GET", "/inspect", index)[0], case["status"])
                            # The base parser can reject before it chooses an HTTP version or writes a status line.
                            self.assertIn(f"Error code: {status}".encode(), self.raw_request(endpoint, request))


if __name__ == "__main__":
    unittest.main()
