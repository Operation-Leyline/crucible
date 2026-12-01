import asyncio
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import threading
import unittest
from unittest.mock import patch

from retry_reasons_client import AsyncWritesClient, Conflict, WritesClient


@contextmanager
def server(reason, succeed_on, retry_after="0.04", *, malformed=False):
    bodies = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            bodies.append(self.rfile.read(int(self.headers["Content-Length"])))
            succeeded = len(bodies) == succeed_on
            value = {"value": "saved"} if succeeded else {"reason": reason}
            if malformed and not succeeded:
                value["attempt"] = "bad"
            body = json.dumps(value).encode()
            self.send_response(200 if succeeded else 409)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            if not succeeded:
                self.send_header("Retry-After", retry_after)
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        thread = threading.Thread(target=http.serve_forever, kwargs={"poll_interval": 0.01})
        thread.start()
        try:
            yield f"http://127.0.0.1:{http.server_port}", bodies
        finally:
            http.shutdown()
            thread.join()


class RetryReasons(unittest.TestCase):
    def test_generated_sync_client(self):
        class Clock:
            def __init__(self):
                self.delays = []

            def now(self):
                return sum(self.delays)

            def sleep(self, delay):
                self.delays.append(delay)

        for reason, token in (("concurrentModification", None), ("writeOutcomeUnknown", "explicit")):
            with self.subTest(reason=reason), server(reason, 2) as (endpoint, bodies):
                clock = Clock()
                with WritesClient(endpoint, clock=clock, base_delay=0.04, max_delay=0.04) as client:
                    with patch.object(client._retry, "_jitter", return_value=0.5):
                        fields = {"value": "write"}
                        if token is not None:
                            fields["clientToken"] = token
                        self.assertEqual(client.write(fields).value, "saved")
                self.assertEqual(len(bodies), 2)
                self.assertEqual(bodies[0], bodies[1])
                wire_token = json.loads(bodies[0])["clientToken"]
                self.assertTrue(wire_token)
                if token is not None:
                    self.assertEqual(wire_token, token)
                self.assertEqual(len(clock.delays), 1)
                self.assertAlmostEqual(clock.delays[0], 0.06)

    def test_malformed_sibling_keeps_retry_classification(self):
        with server("concurrentModification", 2, "0", malformed=True) as (endpoint, bodies):
            with WritesClient(endpoint, base_delay=0) as client:
                self.assertEqual(client.write({"value": "write"}).value, "saved")
            self.assertEqual(len(bodies), 2)
            self.assertEqual(bodies[0], bodies[1])

    def test_generated_sync_client_returns_typed_errors_and_bounds_attempts(self):
        for reason, attempts in (("invalidState", 1), ("writeOutcomeUnknown", 3)):
            with self.subTest(reason=reason), server(reason, 0, "0") as (endpoint, bodies):
                with WritesClient(endpoint, max_attempts=3, base_delay=0) as client:
                    with self.assertRaises(Conflict) as caught:
                        client.write({"value": "write"})
                self.assertEqual(caught.exception.reason, reason)
                self.assertEqual(len(bodies), attempts)
                self.assertTrue(all(body == bodies[0] for body in bodies))
        with server("writeOutcomeUnknown", 0, "120") as (endpoint, bodies):
            with WritesClient(endpoint) as client:
                with self.assertRaises(TimeoutError):
                    client.write({"value": "write"}, timeout=0.3)
            self.assertEqual(len(bodies), 1)

    def test_generated_async_client_returns_typed_errors_and_bounds_attempts(self):
        async def check():
            for reason, attempts in (("organizationSuspended", 1), ("versionMismatch", 1),
                                     ("invalidState", 1), ("futureReason", 1), ("writeOutcomeUnknown", 3)):
                with self.subTest(reason=reason), server(reason, 0, "0") as (endpoint, bodies):
                    async with AsyncWritesClient(endpoint, max_attempts=3, base_delay=0) as client:
                        with self.assertRaises(Conflict) as caught:
                            await client.write({"value": "write"})
                    self.assertEqual(caught.exception.reason, reason)
                    self.assertEqual(caught.exception.retryable, attempts > 1)
                    self.assertEqual(len(bodies), attempts)
                    self.assertTrue(all(body == bodies[0] for body in bodies))
            with server("writeOutcomeUnknown", 0, "120") as (endpoint, bodies):
                async with AsyncWritesClient(endpoint) as client:
                    with self.assertRaises(TimeoutError):
                        await client.write({"value": "write"}, timeout=0.3)
                self.assertEqual(len(bodies), 1)

        asyncio.run(check())
