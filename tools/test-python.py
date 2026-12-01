"""Generate, type-check, and exercise a Python SDK with this interpreter."""
import os
import queue
import shutil
from sdk_test_support import version_header_model
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from sdk_test_support import describe_sdk, generator_command, snippets
from test_python_sdk_release import qualify_release

ROOT = Path(__file__).resolve().parents[1]


def run(*args, **kwargs):
    subprocess.run(generator_command(args), cwd=ROOT, check=True, **kwargs)


def qualify(package):
    payload_bindings = []
    for protocol, module in (("crucible.protocols#json", "payloadbindings_client"),):
        output = package.parent / module
        run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
            "tests/models/payload-bindings",
            "--out", str(output), "--package-name", module.replace("_", "-"), "--module-name", module)
        run(sys.executable, "-m", "mypy", str(output / "src"))
        payload_bindings.append(output)
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/models/weather", "--out", str(package),
        "--package-name", "weather-client", "--module-name", "weather_client",
        "--endpoint", "https://weather.example")
    extended = package.parent / "extended"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/models/extended-types", "--out", str(extended),
        "--package-name", "types-client", "--module-name", "types_client")
    payload = package.parent / "payload"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/models/error-payloads", "--out", str(payload),
        "--package-name", "wire-client", "--module-name", "wire_client")
    policy = package.parent / "policy"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/models/runtime-policy", "--out", str(policy),
        "--package-name", "policy-client", "--module-name", "policy_client")
    # Typed permissions: the open permission types and the registry
    # (tests/test_permissions.py), from the shared .cru fixture.
    permissions = package.parent / "permissions"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/fixtures/permissions", "--out", str(permissions),
        "--package-name", "leyline-client", "--module-name", "leyline_client")
    error_docs = package.parent / "error-docs"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        str(version_header_model(package.parent)), "--out", str(error_docs),
        "--package-name", "error-docs-client", "--module-name", "error_docs_client")
    run(sys.executable, "-m", "mypy", str(error_docs / "src"))
    named_header = package.parent / "named-header"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/models/version-header-named", "--out", str(named_header),
        "--package-name", "version-header-client", "--module-name", "version_header_client")
    protocols = [error_docs, named_header]
    retry_reasons = package.parent / "retry-reasons"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/models/retryable-reasons", "--out", str(retry_reasons),
        "--package-name", "retry-reasons-client", "--module-name", "retry_reasons_client")
    run(sys.executable, "-m", "mypy", str(retry_reasons / "src"))
    protocols.append(retry_reasons)
    docs = package.parent / "docs"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/models/client-docs", "--out", str(docs),
        "--package-name", "docs-client", "--module-name", "docs_client")
    run(sys.executable, "-m", "mypy", str(docs / "src"))
    protocols.append(docs)
    readiness = package.parent / "readiness"
    shutil.copytree(ROOT / "crates/crucible-codegen-python/tests/fixtures/readiness", readiness)
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "sdk", "generate",
        "--file", str(readiness / "crucible-sdk.toml"))
    notes = readiness / "generated"
    run(sys.executable, "-m", "mypy", str(notes / "src"))
    run(sys.executable, "-m", "mypy", "--strict", "--follow-imports=silent",
        "crates/crucible-codegen-python/tests/fixtures/readiness/consumer.py",
        env=dict(os.environ, MYPYPATH=str(notes / "src")))
    protocols.append(notes)
    env = dict(os.environ, PYTHONPATH=os.pathsep.join(str(item / "src") for item in (package, extended, payload, policy, permissions, *protocols, *payload_bindings)))
    run(sys.executable, "-m", "mypy", str(package / "src"))
    run(sys.executable, "-m", "mypy", str(extended / "src"))
    run(sys.executable, "-m", "mypy", str(payload / "src"))
    run(sys.executable, "-m", "mypy", str(policy / "src"))
    run(sys.executable, "-m", "mypy", str(permissions / "src"))
    check_snippets(package, package.parent / "samples")
    if not os.environ.get("WEATHER_BIN"):
        run("cargo", "build", "--locked", "-q", "--manifest-path", "e2e/Cargo.toml", "-p", "weather-service")
    target = Path(os.environ.get("CARGO_TARGET_DIR", "e2e/target"))
    if not target.is_absolute():
        target = ROOT / target
    binary = Path(os.environ["WEATHER_BIN"]) if os.environ.get("WEATHER_BIN") else target / "debug" / ("weather-service.exe" if os.name == "nt" else "weather-service")
    server = subprocess.Popen([str(binary)], cwd=ROOT, stdout=subprocess.PIPE,
                              text=True, creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
    try:
        started = queue.Queue()
        def drain():
            started.put(server.stdout.readline().strip())
            for _ in server.stdout:
                pass
        threading.Thread(target=drain, daemon=True).start()
        line = started.get(timeout=30)
        if not line.startswith("listening on "):
            raise RuntimeError("weather service failed to start: " + line)
        env["WEATHER_URL"] = "http://" + line.removeprefix("listening on ")
        run(sys.executable, "-m", "unittest", "discover", "-s", "crates/crucible-codegen-python/tests",
            "-p", "test_*.py", "-v", env=env)
    finally:
        server.terminate()
        server.wait(timeout=10)
    # Exercise the public error API from its installed wheel as well as source.
    run(sys.executable, "-m", "build", "--wheel", str(error_docs))
    with tempfile.TemporaryDirectory() as installed:
        wheel = next((error_docs / "dist").glob("*.whl"))
        run(sys.executable, "-m", "pip", "install", "--no-deps", "--target", installed, str(wheel))
        run(sys.executable, "crates/crucible-codegen-python/tests/test_error_docs.py",
            env=dict(os.environ, PYTHONPATH=installed))
    run(sys.executable, "-m", "build", "--wheel", str(package))
    with tempfile.TemporaryDirectory() as installed:
        wheel = next((package / "dist").glob("*.whl"))
        run(sys.executable, "-m", "pip", "install", "--no-deps", "--target", installed, str(wheel))
        run(sys.executable, "-c", "from weather_client import WeatherClient, AsyncWeatherClient, CreateCityInput; from importlib.resources import files; assert files('weather_client').joinpath('py.typed').is_file(); assert files('weather_client').joinpath('crucible.json').is_file()",
            env=dict(os.environ, PYTHONPATH=installed))


def check_snippets(weather, samples):
    """The crucible.sdks/1 snippets (docs/docs.md) type-check against the
    packages they describe: each is described with the options its package
    was generated with, so every name in it is one the package declares."""
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "python",
        "tests/models/samples", "--out", str(samples),
        "--package-name", "samples-client", "--module-name", "samples_client")
    for name, package, model, options in (
        ("weather", weather, "tests/models/weather",
         ['package = "weather-client"', 'module_name = "weather_client"',
          'endpoint = "https://weather.example"']),
        ("samples", samples, "tests/models/samples",
         ['package = "samples-client"', 'module_name = "samples_client"']),
    ):
        table = "\n".join(['[sdk.python]', 'out = "generated/python"', *options, ""])
        document = describe_sdk(table, ROOT / model)
        with tempfile.TemporaryDirectory(prefix=f"crucible-python-snippets-{name}-") as directory:
            count = 0
            for _, operation, variant, text in snippets(document):
                (Path(directory) / f"{operation}_{variant}.py").write_text(text, encoding="utf-8")
                count += 1
            if count == 0:
                raise RuntimeError(f"no Python snippets for {name}")
            run(sys.executable, "-m", "mypy", directory,
                env=dict(os.environ, MYPYPATH=str(package / "src")))


if __name__ == "__main__":
    # Cargo caches can restore generated output without its ownership marker.
    # A fresh owned directory also prevents stale output from hiding failures.
    with tempfile.TemporaryDirectory(prefix="crucible-python-") as output:
        qualify(Path(output) / "sdk")
        qualify_release(Path(output) / "release")
    run(sys.executable, "tools/test-native-streaming.py", "python")
