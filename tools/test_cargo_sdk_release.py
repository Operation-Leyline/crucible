"""Build and publish a Rust SDK against a local HTTPS Cargo sparse index."""

import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import ssl
import struct
import subprocess
import sys
import tarfile
import tempfile
import threading


ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "weather-sdk"
ENTRY = "/sdk/we/at/weather-sdk"
TOKEN = "local-cargo-token"


class Index(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, data=b""):
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def json(self, data):
        self.reply(200, json.dumps(data).encode())

    def do_GET(self):
        origin = f"https://127.0.0.1:{self.server.server_port}"
        if self.path == "/sdk/config.json":
            self.json({"dl": f"{origin}/files/{{version}}.crate", "api": origin,
                       "auth-required": True})
        elif self.path == "/runtime/config.json":
            self.json({"dl": f"{origin}/runtime/files/{{crate}}"})
        elif self.path == "/runtime/cr/uc/crucible-client-runtime-rust":
            self.json({"name": "crucible-client-runtime-rust", "vers": self.server.runtime,
                       "cksum": "0" * 64, "deps": [], "features": {}, "yanked": False})
        elif self.path == ENTRY:
            if self.headers.get("Authorization") != TOKEN:
                self.reply(401)
            elif self.server.crates:
                entries = [
                    json.dumps({"name": PACKAGE, "vers": version, "deps": [], "features": {},
                                "cksum": checksum, "yanked": False})
                    for version, (_, checksum) in self.server.crates.items()
                ]
                self.reply(200, "\n".join(entries).encode())
            else:
                self.reply(404)
        elif self.path.startswith("/files/") and self.headers.get("Authorization") == TOKEN:
            version = self.path.removeprefix("/files/").removesuffix(".crate")
            self.reply(200, self.server.crates[version][0])
        else:
            self.reply(404)

    def do_DELETE(self):
        if self.headers.get("Authorization") != "Bearer local-minted-token":
            self.reply(401)
        elif self.path == "/tokens":
            self.reply(204)
        elif self.path == "/redirect":
            self.send_response(307)
            self.send_header("Location", "/tokens")
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            self.reply(404)

    def do_PUT(self):
        if self.path != "/api/v1/crates/new" or self.headers.get("Authorization") != TOKEN:
            self.reply(403)
            return
        data = self.rfile.read(int(self.headers["Content-Length"]))
        json_size, = struct.unpack_from("<I", data)
        metadata = json.loads(data[4 : 4 + json_size])
        crate_size, = struct.unpack_from("<I", data, 4 + json_size)
        crate = data[8 + json_size :]
        assert len(crate) == crate_size and metadata["name"] == PACKAGE
        version = metadata["vers"]
        assert version not in self.server.crates
        checksum = "f" * 64 if self.server.corrupt_checksum else hashlib.sha256(crate).hexdigest()
        self.server.crates[version] = crate, checksum
        self.json({"warnings": {"invalid_categories": [], "invalid_badges": [], "other": []}})


def exercise(cli, root, server, cert):
    repo = root / "service"
    shutil.copytree(ROOT / "tests/models/weather", repo / "model")
    cargo_home = root / "cargo-home"
    cargo_home.mkdir()
    origin = f"https://127.0.0.1:{server.server_port}"
    (cargo_home / "config.toml").write_text(
        f'[source.crates-io]\nreplace-with = "runtime"\n'
        f'[source.runtime]\nregistry = "sparse+{origin}/runtime/"\n',
        encoding="utf-8",
    )
    env = dict(os.environ, CARGO_HOME=str(cargo_home), CARGO_HTTP_CAINFO=str(cert),
               CARGO_REGISTRIES_TEAM_SDK_INDEX=f"sparse+{origin}/sdk/",
               CARGO_REGISTRIES_TEAM_SDK_TOKEN=TOKEN, NO_PROXY="127.0.0.1")
    sdk_file = repo / "crucible-sdk.toml"
    declaration = f"""
schema_version = 1
model = "model"

[sdk.rust]
package = "{PACKAGE}"
out = "generated"
license = "Apache-2.0"
repository = "https://example.com/weather"
provenance = "minimal"
channel = {{ cargo = "team-sdk" }}
"""
    sdk_file.write_text(declaration, encoding="utf-8")

    def git(*args):
        subprocess.run(["git", "-c", "user.name=SDK Test", "-c", "user.email=test@example.com",
                        *args], cwd=repo, check=True, capture_output=True,
                       env={**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull})

    def run(*args, success=True):
        result = subprocess.run([cli, "sdk", *map(str, args)], cwd=repo, env=env,
                                capture_output=True, text=True, timeout=180)
        log = result.stdout + result.stderr
        assert (result.returncode == 0) == success, log
        assert TOKEN not in log
        return log

    git("init", "-q")
    git("add", ".")
    git("commit", "-qm", "fixture")
    assert "--first-release" in run("plan", success=False)
    assert "0.1.0" in run("plan", "--first-release", "rust")
    release = root / "release"
    run("build", "--out", release, "--first-release", "rust")
    run("verify", release)
    artifact = release / "rust" / f"{PACKAGE}-0.1.0.crate"
    with tarfile.open(artifact) as crate:
        prefix = f"{PACKAGE}-0.1.0"
        provenance = json.load(crate.extractfile(f"{prefix}/crucible.json"))
        assert provenance["schemaVersion"] == 2 and provenance["language"] == "rust"
        assert provenance["contentDigest"] and provenance["generatorChanges"]
        assert "generatorRevision" not in provenance and "source" not in provenance
        assert json.load(crate.extractfile(f"{prefix}/crucible-model.json"))
    assert "cargo publish --no-verify" in run("publish", release)
    assert not server.crates
    run("publish", release, "--execute")
    assert server.crates["0.1.0"][0] == artifact.read_bytes()
    assert "unchanged" in run("plan")
    sdk_file.write_text(declaration + 'description = "Updated SDK"\n', encoding="utf-8")
    git("add", "crucible-sdk.toml")
    git("commit", "-qm", "update metadata")
    assert "0.1.1" in run("plan")
    bumped = root / "bumped"
    run("build", "--out", bumped)
    server.corrupt_checksum = True
    failed_publish = run("publish", bumped, "--execute", success=False)
    assert "sparse index checksum for 0.1.1 differs from the tested .crate" in failed_publish, failed_publish
    uploaded, reported_checksum = server.crates["0.1.1"]
    assert uploaded == (bumped / "rust" / f"{PACKAGE}-0.1.1.crate").read_bytes()
    assert reported_checksum != hashlib.sha256(uploaded).hexdigest()


def tls_fixture(root):
    cert, key = root / "cert.pem", root / "key.pem"
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
         "-addext", "basicConstraints=critical,CA:FALSE", "-keyout", key, "-out", cert],
        check=True, capture_output=True,
    )
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    return tls, cert


def serve_revocation(root):
    tls, cert = tls_fixture(root)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Index) as server:
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        print(json.dumps({"port": server.server_port, "cert": str(cert)}), flush=True)
        server.serve_forever()


def main(cli, runtime):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        tls, cert = tls_fixture(root)
        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Index) as server:
            server.socket = tls.wrap_socket(server.socket, server_side=True)
            server.crates = {}
            server.corrupt_checksum = False
            server.runtime = runtime
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                exercise(cli, root, server, cert)
            finally:
                server.shutdown()
                thread.join()


if __name__ == "__main__":
    if sys.argv[1] == "--revocation-server":
        serve_revocation(Path(sys.argv[2]))
    else:
        main(Path(sys.argv[1]).resolve(), sys.argv[2])
