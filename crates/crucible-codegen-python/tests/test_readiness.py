import asyncio
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Queue
from threading import Thread
import unittest

from notes_client import AsyncNotesClient, NotesClient, NotesException, Problem, UNSET, UpdateInput, UploadInput


class ReadinessTests(unittest.IsolatedAsyncioTestCase):
    @classmethod
    def setUpClass(cls):
        cls.responses = Queue()
        cls.requests = Queue()

        class Handler(BaseHTTPRequestHandler):
            def handle_request(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                cls.requests.put((self.command, body, self.headers.get("x-amz-content-sha256")))
                status, response, headers = cls.responses.get(timeout=10)
                self.send_response(status)
                self.send_header("Content-Length", str(len(response)))
                self.send_header("X-Request-Id", "notes-request")
                for name, value in headers.items():
                    self.send_header(name, value)
                self.end_headers()
                self.wfile.write(response)

            do_GET = do_POST = do_PUT = do_PATCH = handle_request

            def log_message(self, *_args):
                pass

        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        cls.thread = Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()
        cls.endpoint = f"http://127.0.0.1:{cls.server.server_port}"

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=10)

    async def call(self, asynchronous, method, *args, **options):
        if asynchronous:
            async with AsyncNotesClient(self.endpoint, **options) as client:
                return await getattr(client, method)(*args)

        def sync_call():
            with NotesClient(self.endpoint, **options) as client:
                return getattr(client, method)(*args)

        return await asyncio.to_thread(sync_call)

    async def test_exact_digest_and_clearable_states_through_retries(self):
        for asynchronous in (False, True):
            for input, expected in (
                (UpdateInput(), b"{}"),
                (UpdateInput(description=None), b'{"description":null}'),
                (UpdateInput(description="caf\u00e9"), b'{"description":"caf\xc3\xa9"}'),
            ):
                with self.subTest(asynchronous=asynchronous, input=input):
                    self.responses.put((503, b"", {}))
                    self.responses.put((200, b"", {}))
                    await self.call(asynchronous, "update", input, base_delay=0)
                    first = self.requests.get_nowait()
                    self.assertEqual(first, self.requests.get_nowait())
                    self.assertEqual(first, ("PATCH", expected, sha256(expected).hexdigest()))

    async def test_empty_and_raw_bodies(self):
        for asynchronous in (False, True):
            for method in ("POST", "PUT", "PATCH"):
                self.responses.put((200, b"", {}))
                await self.call(asynchronous, "empty_" + method.lower())
                self.assertEqual(self.requests.get_nowait(), (method, b"", sha256(b"").hexdigest()))
            self.responses.put((200, b"", {}))
            data = b"\x00\xff\r\n"
            await self.call(asynchronous, "upload", UploadInput(data=data))
            self.assertEqual(self.requests.get_nowait(), ("POST", data, sha256(data).hexdigest()))

    async def test_supplied_digest_is_preserved(self):
        for asynchronous in (False, True):
            self.responses.put((200, b"", {}))
            await self.call(asynchronous, "empty_post",
                            headers={"X-Amz-Content-Sha256": "supplied"})
            self.assertEqual(self.requests.get_nowait(), ("POST", b"", "supplied"))

    async def test_malformed_modeled_errors_retain_response(self):
        for asynchronous in (False, True):
            for body in (
                b"{}",
                b'{"message":null}',
                b'{"message":123}',
                b'{"message":"known","nested":{}}',
                b'{"message":"known","nested":{"valid":1}}',
                b'{"message":"known","extra":NaN}',
                b'{"message":"known","extra":Infinity}',
                b'{"message":"known","extra":-Infinity}',
            ):
                with self.subTest(asynchronous=asynchronous, body=body):
                    self.responses.put((409, body, {"X-Crucible-Error": "Problem"}))
                    with self.assertRaises(NotesException) as caught:
                        await self.call(asynchronous, "inspect")
                    error = caught.exception
                    self.assertIs(type(error), NotesException)
                    self.assertEqual(error.name, "Problem")
                    self.assertEqual(error.metadata.status, 409)
                    self.assertEqual(error.metadata.request_id, "notes-request")
                    self.assertEqual(error.metadata.body, body)
                    self.assertEqual(error.fields, {})
                    self.assertEqual(self.requests.get_nowait(), ("GET", b"", None))

    async def test_only_headers_supply_header_bound_values(self):
        body = b'{"message":"known","detail":"body"}'
        for asynchronous in (False, True):
            for headers, detail in (({}, UNSET), ({"X-Detail": "wire"}, "wire")):
                with self.subTest(asynchronous=asynchronous, headers=headers):
                    self.responses.put((200, body, headers))
                    result = await self.call(asynchronous, "inspect")
                    self.assertEqual(result.detail, detail)
                    self.assertEqual(self.requests.get_nowait(), ("GET", b"", None))
                    self.responses.put((409, body, {"X-Crucible-Error": "Problem", **headers}))
                    with self.assertRaises(Problem) as caught:
                        await self.call(asynchronous, "inspect")
                    self.assertEqual(caught.exception.detail, detail)
                    self.assertEqual(caught.exception.message, "known")
                    self.assertEqual(self.requests.get_nowait(), ("GET", b"", None))
