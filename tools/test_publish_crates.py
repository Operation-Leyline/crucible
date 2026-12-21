from contextlib import redirect_stdout
from datetime import datetime, timezone
from io import BytesIO, StringIO
from subprocess import CompletedProcess
from unittest import TestCase
from unittest.mock import Mock, call, patch
from urllib.error import HTTPError

if __package__:
    from . import publish_crates as publish
else:
    import publish_crates as publish


RATE_LIMIT_ERROR = (
    "error: failed to publish to registry at https://crates.io\n\nCaused by:\n"
    "  the remote server responded with an error (status 429 Too Many Requests):"
)


class PublishTests(TestCase):
    @classmethod
    def setUpClass(cls):
        cls.packages = publish.workspace_packages(publish.ROOT)

    def test_workspace_order(self):
        plan = publish.build_plan(self.packages)
        names = [package["name"] for package in plan]
        self.assertEqual(len(names), 38)
        self.assertIn("crucible-oauth", names)
        self.assertEqual(names[:2], list(publish.FIRST))
        for name in ("crucible-cli", "crucible-lsp", "weather-service", "leyline-sdk-consumer"):
            self.assertNotIn(name, names)
        positions = {name: index for index, name in enumerate(names)}
        for package in plan:
            for dep in package["dependencies"]:
                if dep["name"] in positions and dep["kind"] != "dev":
                    self.assertLess(positions[dep["name"]], positions[package["name"]])

    def test_only_and_skip_exact_version(self):
        wire, client = publish.FIRST
        already_published = Mock(side_effect=lambda name, version: name == wire)
        plan = publish.build_plan(self.packages, {client, wire}, already_published)
        self.assertEqual([package["name"] for package in plan], [client])
        version = plan[0]["version"]
        self.assertEqual([call.args for call in already_published.call_args_list],
                         [(wire, version), (client, version)])
        with self.assertRaisesRegex(ValueError, "Unknown or unpublished"):
            publish.build_plan(self.packages, {"crucible-cli"})

    @patch.object(publish, "urlopen")
    def test_index_lookup(self, open_url):
        open_url.return_value = BytesIO(b'{"vers":"0.9.0"}\n{"vers":"0.10.0","yanked":true}\n')
        self.assertTrue(publish.is_published("crucible-wire", "0.10.0"))
        request = open_url.call_args.args[0]
        self.assertEqual(request.full_url, "https://index.crates.io/cr/uc/crucible-wire")
        open_url.side_effect = HTTPError(request.full_url, 404, "Not found", {}, None)
        self.assertFalse(publish.is_published("crucible-wire", "0.10.0"))
        open_url.side_effect = HTTPError(request.full_url, 503, "Unavailable", {}, None)
        with self.assertRaises(HTTPError):
            publish.is_published("crucible-wire", "0.10.0", wait=True)

    def test_publish_cooldown(self):
        now = datetime(2025, 7, 18, 20, 0, tzinfo=timezone.utc)
        error = RATE_LIMIT_ERROR
        self.assertEqual(publish.publish_cooldown(error + "\nRetry-After: 45\n", now), 45)
        self.assertEqual(publish.publish_cooldown(error + "\nRetry-After: bad\n", now), 600)
        self.assertEqual(publish.publish_cooldown(
            error + " Please try again after Fri, 18 Jul 2025 20:00:34\n GMT or email help.", now), 34)
        self.assertIsNone(publish.publish_cooldown(error.replace("429", "403") + "\nRetry-After: 45"))
        self.assertIsNone(publish.publish_cooldown("error: rustc failed on line 429\nRetry-After: 45"))

    @patch.object(publish.time, "sleep")
    @patch.object(publish, "urlopen")
    def test_index_rate_limit_wait_is_opt_in(self, open_url, sleep):
        crate, version = "crucible-wire", "0.10.0"
        limited = HTTPError(publish.index_url(crate), 429, "Rate limited", {"Retry-After": "2"}, None)
        open_url.side_effect = limited
        with self.assertRaises(HTTPError):
            publish.is_published(crate, version)
        sleep.assert_not_called()
        open_url.side_effect = [limited, BytesIO(b'{"vers":"0.10.0"}\n')]
        self.assertTrue(publish.is_published(crate, version, wait=True))
        sleep.assert_called_once_with(2)

    @patch.object(publish.time, "sleep")
    @patch.object(publish, "run_cargo")
    def test_retry_upload_then_continue(self, cargo, sleep):
        plan = publish.build_plan(self.packages, set(publish.FIRST))
        cargo.side_effect = [
            CompletedProcess([], 101, stderr=RATE_LIMIT_ERROR + "\nRetry-After: 3\n"),
            CompletedProcess([], 0),
            CompletedProcess([], 0),
        ]
        with redirect_stdout(StringIO()):
            publish.execute(plan, dry_run=False, wait=True)
        sleep.assert_called_once_with(3)
        command = ["publish", "--locked", "--registry", "crates-io", "-p"]
        wire, client = publish.FIRST
        self.assertEqual(cargo.call_args_list, [
            call([*command, wire, "--color", "never"]),
            call([*command, wire, "--color", "never"]),
            call([*command, client, "--color", "never"]),
        ])

    @patch.object(publish.time, "sleep")
    @patch.object(publish, "run_cargo")
    def test_cargo_errors_stop_without_echoing_diagnostics(self, cargo, sleep):
        plan = publish.build_plan(self.packages, set(publish.FIRST))
        for dry_run, wait, error in (
            (False, False, RATE_LIMIT_ERROR),
            (False, True, RATE_LIMIT_ERROR.replace("429", "403")),
            (True, True, "package list failed"),
        ):
            with self.subTest(dry_run=dry_run, wait=wait):
                cargo.reset_mock()
                cargo.return_value = CompletedProcess([], 101, stderr=error + " secret-from-provider")
                with redirect_stdout(StringIO()) as output, self.assertRaises(ValueError) as failure:
                    publish.execute(plan, dry_run=dry_run, wait=wait)
                cargo.assert_called_once()
                self.assertNotIn("secret-from-provider", output.getvalue() + str(failure.exception))
                if dry_run:
                    self.assertEqual(cargo.call_args.args[0][:2], ["package", "--list"])
        sleep.assert_not_called()
