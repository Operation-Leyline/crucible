"""Exercise the SDK commands against a local HTTPS Python package index."""

import base64
import email.policy
from email.parser import BytesParser
import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import sys
import threading
import zipfile

from sdk_test_support import generator_command

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "weather-client"
API_TOKEN = "pypi-local-test"
MINTED_TOKEN = "pypi-local-minted"
AUTH = "Basic " + base64.b64encode(f"__token__:{API_TOKEN}".encode()).decode()
MINTED_AUTH = "Basic " + base64.b64encode(f"__token__:{MINTED_TOKEN}".encode()).decode()


class Index(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, body=b"", content_type="application/json", message=None):
        self.send_response(status, message)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def json(self, payload):
        self.reply(200, json.dumps(payload).encode())

    def do_GET(self):
        if self.path == f"/simple/{PACKAGE}/":
            if not self.server.files:
                self.reply(404)
                return
            self.json({"meta": {"api-version": "1.0"}, "files": [
                {"filename": name, "url": f"/files/{name}",
                 "hashes": {"sha256": hashlib.sha256(data).hexdigest()},
                 "yanked": name in self.server.yanked}
                for name, data in self.server.files.items()
            ]})
        elif self.path.startswith("/files/"):
            name = self.path.removeprefix("/files/")
            if name in self.server.files:
                self.server.downloads.append(name)
                self.reply(200, self.server.files[name], "application/octet-stream")
            else:
                self.reply(404)
        elif self.path == "/_/oidc/audience":
            self.json({"audience": "local-index"})
        elif self.path == "/identity?job=local&audience=local-index":
            if self.headers.get("Authorization") != "Bearer fake-actions-token":
                self.reply(403)
            else:
                self.json({"value": "fake-identity"})
        else:
            self.reply(404)

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/_/oidc/mint-token":
            if self.headers.get("Authorization") or json.loads(body) != {"token": "fake-identity"}:
                self.reply(403)
                return
            self.server.mints += 1
            self.json({"token": MINTED_TOKEN})
            return
        if self.path != "/legacy/" or self.headers.get("Authorization") != self.server.upload_auth:
            self.reply(403)
            return
        wrapped = (
            f"Content-Type: {self.headers['Content-Type']}\r\n\r\n".encode() + body
        )
        form = BytesParser(policy=email.policy.default).parsebytes(wrapped)
        for part in form.iter_parts():
            if part.get_param("name", header="Content-Disposition") == "content":
                name = part.get_filename()
                if name in self.server.files:
                    self.reply(409)
                    return
                if self.server.allow_uploads == 0:
                    self.reply(400, message=f"Bad Request {MINTED_TOKEN}")
                    return
                if self.server.allow_uploads is not None:
                    self.server.allow_uploads -= 1
                self.server.files[name] = part.get_payload(decode=True)
                self.reply(200)
                return
        self.reply(400)


def qualify_release(root):
    repo = root / "service"
    shutil.copytree(ROOT / "tests/models/weather", repo / "model")
    cert, key = root / "cert.pem", root / "key.pem"
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
         "-addext", "basicConstraints=critical,CA:FALSE", "-keyout", key, "-out", cert],
        check=True, capture_output=True,
    )
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Index) as server:
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        server.files = {}
        server.mints = 0
        server.yanked = set()
        server.downloads = []
        server.upload_auth = AUTH
        server.allow_uploads = None
        address = f"https://127.0.0.1:{server.server_port}"
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            exercise(repo, root, server, address, cert)
        finally:
            server.shutdown()
            thread.join()


def exercise(repo, root, server, address, cert):
    env = dict(os.environ)
    for name in ("TWINE_USERNAME", "TWINE_PASSWORD", "PYPI_TOKEN", "ACTIONS_ID_TOKEN_REQUEST_URL",
                 "ACTIONS_ID_TOKEN_REQUEST_TOKEN"):
        env.pop(name, None)
    env.update(TWINE_CERT=str(cert), NO_PROXY="127.0.0.1",
               PATH=str(Path(sys.executable).parent) + os.pathsep + env["PATH"])
    token_env = dict(env, PYPI_TOKEN=API_TOKEN)
    sdk = repo / "crucible-sdk.toml"
    declaration = f"""
schema_version = 1
model = "model"

[sdk.python]
out = "generated"
package = "{PACKAGE}"
module_name = "weather_client"
version = "0.1.0"
description = "Fixture SDK"
repository = "https://example.com/repo"
homepage = "https://example.com"
documentation = "https://example.com/docs"
license_file = "LICENSE"
authors = ["Weather Team <team@example.com>"]
keywords = ["weather"]
readme = "README.md"
agents = "AGENTS.md"
provenance = "minimal"
channel = {{ pypi = "{address}/legacy/" }}
test = [["python3", "consumer.py", "{{artifact}}", "{{sdist}}"]]
"""
    sdk.write_text(declaration, encoding="utf-8")
    (repo / "README.md").write_text("# Fixture SDK\n", encoding="utf-8")
    (repo / "LICENSE").write_text("Fixture license\n", encoding="utf-8")
    (repo / "AGENTS.md").write_text("# Fixture agents\n", encoding="utf-8")
    (repo / "consumer.py").write_text(
        """import importlib.resources
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

wheel, sdist = map(Path, sys.argv[1:])
with tempfile.TemporaryDirectory() as installed:
    subprocess.run([sys.executable, "-m", "pip", "install", "--no-deps", "--no-index",
                    "--target", installed, str(wheel)], check=True)
    sys.path.insert(0, installed)
    from weather_client import WeatherClient
    assert WeatherClient.__name__ == "WeatherClient"
    data = importlib.resources.files("weather_client")
    provenance = json.loads(data.joinpath("crucible.json").read_text())
    assert provenance["schemaVersion"] == 2 and provenance["language"] == "python"
    assert "source" not in provenance and "generatorRevision" not in provenance
    assert json.loads(data.joinpath("crucible-model.json").read_text())
    assert data.joinpath("AGENTS.md").read_text() == "# Fixture agents\\n"
with tarfile.open(sdist) as archive:
    prefix = sdist.name.removesuffix(".tar.gz")
    for name in ["README.md", "LICENSE", "src/weather_client/AGENTS.md",
                 "src/weather_client/crucible.json", "src/weather_client/crucible-model.json"]:
        assert archive.getmember(f"{prefix}/{name}").isfile()
""", encoding="utf-8",
    )

    def git(*args):
        subprocess.run(["git", "-c", "user.name=SDK Test", "-c", "user.email=test@example.com",
                        *args], cwd=repo, check=True, capture_output=True)

    def cli(*args, environment=token_env, succeeds=True):
        command = generator_command(("cargo", "run", "--locked", "-q", "-p", "crucible-cli",
                                     "--", "sdk", *map(str, args)))
        # Cargo locates the workspace through its manifest. The fixture stays
        # the CLI's current directory whether the command is frozen or not.
        if command[0] == "cargo":
            command = (*command[:2], "--manifest-path", str(ROOT / "Cargo.toml"), *command[2:])
        result = subprocess.run(command, cwd=repo, env=environment, capture_output=True, text=True)
        assert (result.returncode == 0) == succeeds, result.stdout + result.stderr
        return result.stdout if succeeds else result.stderr

    git("init", "-q")
    git("add", ".")
    git("commit", "-qm", "fixture")
    assert "--first-release" in cli("plan", succeeds=False)
    first = root / "first"
    cli("build", "--first-release", "python", "--out", first)
    preview = cli("publish", first)
    assert "twine upload --non-interactive" in preview and ".whl" in preview and ".tar.gz" in preview
    assert not server.files and server.mints == 0

    release = json.loads((first / "release.json").read_text())["sdks"]["python"]
    wheel = next(first / item["path"] for item in release["distributions"] if item["path"].endswith(".whl"))
    tested_wheel = wheel.read_bytes()
    wheel.write_bytes(b"tampered")
    assert "not the artifact" in cli("verify", first, succeeds=False)
    wheel.write_bytes(tested_wheel)
    cli("verify", first)
    with zipfile.ZipFile(wheel) as archive:
        metadata = archive.read("weather_client-0.1.0.dist-info/METADATA").decode()
        assert "Summary: Fixture SDK" in metadata and "Author-email: Weather Team" in metadata
        assert "Project-URL: Documentation, https://example.com/docs" in metadata
        assert "License-File: LICENSE" in metadata

    cli("publish", first, "--execute")
    assert server.files[wheel.name] == tested_wheel and len(server.files) == 2
    unchanged = json.loads(cli("plan", "--json"))["sdks"]["python"]
    assert "version" not in unchanged and unchanged["last"]["version"] == "0.1.0"
    assert server.downloads[-1].endswith(".whl")
    del server.files[wheel.name]
    unchanged = json.loads(cli("plan", "--json"))["sdks"]["python"]
    assert "version" not in unchanged and server.downloads[-1].endswith(".tar.gz")
    server.files[wheel.name] = tested_wheel
    server.yanked.update(server.files)

    sdk.write_text(declaration.replace("Fixture SDK", "Updated fixture SDK"), encoding="utf-8")
    git("add", sdk.name)
    git("commit", "-qm", "change metadata")
    updated = json.loads(cli("plan", "--json"))["sdks"]["python"]
    assert updated["version"] == "0.1.1"
    second = root / "second"
    cli("build", "--out", second)
    server.upload_auth = MINTED_AUTH
    oidc_env = dict(env, ACTIONS_ID_TOKEN_REQUEST_URL=address + "/identity?job=local",
                    ACTIONS_ID_TOKEN_REQUEST_TOKEN="fake-actions-token")
    cli("publish", second, environment=oidc_env)
    assert server.mints == 0 and len(server.files) == 2
    bad_oidc_env = dict(oidc_env, ACTIONS_ID_TOKEN_REQUEST_TOKEN="wrong-token")
    denied = cli("publish", second, "--execute", environment=bad_oidc_env, succeeds=False)
    assert "OIDC returned HTTP 403" in denied and "wrong-token" not in denied, denied
    assert server.mints == 0 and len(server.files) == 2
    server.allow_uploads = 1
    rejected = cli("publish", second, "--execute", environment=oidc_env, succeeds=False)
    assert "400 Bad Request" in rejected and MINTED_TOKEN not in rejected, rejected
    assert len(server.files) == 3 and server.mints == 1
    server.allow_uploads = None
    cli("publish", second, "--execute", environment=oidc_env)
    assert len(server.files) == 4 and server.mints == 2
    cli("publish", second, "--execute", environment=oidc_env)
    assert server.mints == 2
