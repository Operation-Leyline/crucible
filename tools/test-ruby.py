"""Qualify native Ruby gems against shared fixtures and real HTTP."""
import os
from sdk_test_support import version_header_model
from pathlib import Path
import subprocess
import sys
import tempfile
from ruby_php_streaming import qualify as qualify_streaming
from sdk_test_support import ROOT, describe_sdk, run, snippets, weather
from sdk_conformance_model import add_clearable_inputs, qualification_model
from sdk_cru_packages import copy_package, rename_shapes, replace_once, write_package
from sdk_http_fixture import fixture

RUBY = os.environ.get("RUBY", "ruby")


def void_package(output):
    """A service whose one operation has no input or output."""
    return write_package(output / "void", "example.void", **{"void.cru": (
        "service Service {\n    version \"1\"\n    protocol json\n    operations [Ping]\n}\n\n"
        "readonly operation Ping {\n    http GET \"/ping\"\n}\n")})


def add_input_members(package, *names):
    """Optional string members on CreateCity's input."""
    replace_once(package, "        clientToken?: string\n",
                 "        clientToken?: string\n" + "".join(f"        {name}?: string\n" for name in names))


def gem(*args, **kwargs):
    run(RUBY, "-rrubygems/gem_runner", "-e", "Gem::GemRunner.new.run(ARGV)", "--", *args, **kwargs)


def error_documentation(output):
    package = output / "error-docs-sdk"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "ruby",
        str(version_header_model(output)), "--out", str(package), "--package-name", "error_docs_client",
        "--module-name", "ErrorDocs", "--package-version", "0.0.0")
    gem("build", "error_docs_client.gemspec", cwd=package)
    installed = output / "error-docs-installed"
    defaults = subprocess.check_output([RUBY, "-r", "rubygems", "-e", "puts Gem.default_dir"], text=True).strip()
    env = dict(os.environ, GEM_HOME=str(installed), GEM_PATH=os.pathsep.join([str(installed), defaults]))
    gem("install", "--no-document", str(package / "error_docs_client-0.0.0.gem"), env=env)
    run(RUBY, str(ROOT / "crates/crucible-codegen-ruby/tests/error_docs.rb"),
        str(ROOT / "tests/conformance/error-docs.json"), env=env)


def qualify(output):
    error_documentation(output)
    package = output / "sdk"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "ruby",
        str(add_clearable_inputs(qualification_model(output))), "--out", str(package), "--package-name", "weather_client",
        "--module-name", "Weather")
    for source in sorted(package.rglob("*.rb")):
        run(RUBY, "-c", str(source))
    run(RUBY, "-I", str(package / "lib"), str(ROOT / "crates/crucible-codegen-ruby/tests/serialization.rb"))
    with weather() as endpoint, fixture() as fixture_url:
        run(RUBY, "-I", str(package / "lib"), str(ROOT / "crates/crucible-codegen-ruby/tests/runtime.rb"),
            env=dict(os.environ, WEATHER_URL=endpoint, FIXTURE_URL=fixture_url,
                     RETRY_CASES=str(ROOT / "tests/conformance/retry.json"),
                     CLEARABLE_CASES=str(ROOT / "tests/conformance/clearable-serialization.json"),
                     HEADER_CASES=str(ROOT / "tests/conformance/header-lists.json")))
        run(RUBY, "-I", str(package / "lib"), str(ROOT / "crates/crucible-codegen-ruby/tests/proxy.rb"),
            env=dict(os.environ, http_proxy=fixture_url, https_proxy=fixture_url, HTTP_PROXY=fixture_url,
                     HTTPS_PROXY=fixture_url, NO_PROXY="", no_proxy=""))
    # String representations must hide sensitive members from every inspection path.
    vault = output / "vault"
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "ruby",
        str(ROOT / "tests/models/client-docs-vault"), "--out", str(vault),
        "--package-name", "vault_client", "--module-name", "Vault")
    for source in sorted(vault.rglob("*.rb")):
        run(RUBY, "-c", str(source), stdout=subprocess.DEVNULL)
    run(RUBY, "-I", str(vault / "lib"), str(ROOT / "crates/crucible-codegen-ruby/tests/describe.rb"))
    gem("build", "weather_client.gemspec", cwd=package)
    consumer = output / "consumer"
    default_gems = subprocess.check_output([RUBY, "-r", "rubygems", "-e", "puts Gem.default_dir"], text=True).strip()
    consumer_env = dict(os.environ, GEM_HOME=str(consumer), GEM_PATH=os.pathsep.join([str(consumer), default_gems]))
    gem("install", "--local", "--no-document",
        str(package / "weather_client-0.0.0.gem"), env=consumer_env)
    run(RUBY, "-r", "weather_client", "-e", "raise unless Weather::CreateCityInput.new(name: 'consumer').name == 'consumer'; Weather::WeatherClient.new(Weather::Runtime::ClientConfig.new(endpoint: 'https://example.invalid')).close",
        env=consumer_env)
    print("Ruby native gem consumer passed")
    void_model = void_package(output)
    renamed_model = copy_package("weather", output / "renamed")
    rename_shapes(renamed_model, {"CitySummary": "String", "Location": "Array", "Sky": "Time",
                                  "Coordinates": "ArgumentError", "PhotoSummary": "IOError"})
    add_input_members(renamed_model, "self", "context", "object", "metadata", "class", "message", "toWire", "describe")
    for name, model in [("empty", ROOT / "tests/models/empty-service"), ("void", void_model), ("renamed", renamed_model)]:
        generated = output / name
        run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "ruby", str(model),
            "--out", str(generated), "--package-name", "weather_client", "--module-name", "Weather")
        client_name = {"empty":"EmptyClient", "void":"ServiceClient", "renamed":"WeatherClient"}[name]
        script = f"Weather::{client_name}.new(Weather::Runtime::ClientConfig.new(endpoint: 'http://127.0.0.1')).close"
        if name == "renamed":
            script += "; input = Weather::CreateCityInput.new(name: 'n', class_value: 'x', to_wire_value: 'y'); raise unless Weather.codec.encode(input, Weather.codec.context('example.weather#CreateCityInput')) == {'name'=>'n','class'=>'x','toWire'=>'y'}"
            script += "; begin; Weather::Runtime::WireCodec.string(7); raise 'Expected native argument error'; rescue ::ArgumentError; end"
        run(RUBY, "-I", str(generated / "lib"), "-r", "weather_client", "-e", script)
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "ruby",
        str(ROOT / "tests/models/extended-types"), "--out", str(output / "extended"),
        "--package-name", "types_client", "--module-name", "Types")
    run(RUBY, "-I", str(output / "extended/lib"), str(ROOT / "crates/crucible-codegen-ruby/tests/extensions.rb"))
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "ruby",
        str(ROOT / "tests/models/error-payloads"), "--out", str(output / "wire"),
        "--package-name", "wire_client", "--module-name", "WireSdk")
    run(RUBY, "-I", str(output / "wire/lib"), str(ROOT / "crates/crucible-codegen-ruby/tests/wire.rb"))
    # Payload Content-Type precedence.
    payload = output / "payload"
    generate(ROOT / "tests/models/payload-bindings", payload, "payload_client", "PayloadSdk")
    run(RUBY, "-I", str(payload / "lib"), str(ROOT / "crates/crucible-codegen-ruby/tests/payload_bindings.rb"))
    # Typed permissions: the open permission classes and the registry, from the shared .cru fixture.
    generate(ROOT / "tests/fixtures/permissions", output / "permissions", "leyline_client", "Leyline")
    run(RUBY, "-I", str(output / "permissions/lib"), str(ROOT / "crates/crucible-codegen-ruby/tests/permissions.rb"))
    print("Ruby empty, void, renamed and extended-type packages passed")
    check_snippets(output)
    qualify_streaming("ruby", output)


def check_snippets(output):
    """The crucible.sdks/1 snippets (docs/docs.md, "Snippets") run against
    the gem they describe, generated with the same options: each parses,
    resolves every constant it names and encodes its input, then fails to
    connect to a closed loopback port, which is the one error tolerated."""
    env = dict(os.environ, WEATHER_ENDPOINT="http://127.0.0.1:9", SAMPLES_ENDPOINT="http://127.0.0.1:9",
               WEATHER_TOKEN="snippet-token")
    count = 0
    for model, package, module in (("weather", "weather_client", "Weather"),
                                   ("samples", "samples_client", "Samples")):
        generated = output / f"snippets-{model}"
        generate(ROOT / "tests/models" / model, generated, package, module)
        document = describe_sdk(f'[sdk.ruby]\nout = "generated/ruby"\npackage = "{package}"\n'
                                f'module_name = "{module}"\n', ROOT / "tests/models" / model)
        directory = output / f"snippets-{model}-programs"
        directory.mkdir(exist_ok=True)
        for _, operation, variant, text in snippets(document):
            path = directory / f"{operation}.{variant}.rb"
            path.write_text(text, encoding="utf-8", newline="\n")
            run(RUBY, "-c", str(path), stdout=subprocess.DEVNULL)
            run(RUBY, "-I", str(generated / "lib"), "-e",
                f"begin; load ARGV[0]; rescue {module}::Runtime::NetworkError; end", str(path), env=env)
            count += 1
    if count == 0:
        raise RuntimeError("no Ruby snippets described")
    print(f"Ruby snippets passed ({count})")


def generate(model, out, package, module, *extra):
    run("cargo", "run", "--locked", "-q", "-p", "crucible-cli", "--", "generate", "ruby", str(model), *extra,
        "--out", str(out), "--package-name", package, "--module-name", module)
    for source in sorted(out.rglob("*.rb")):
        run(RUBY, "-c", str(source), stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    explicit = os.environ.get("RUBY_TEST_OUTPUT")
    if explicit:
        directory = Path(explicit).resolve()
        directory.mkdir(parents=True, exist_ok=True)
        qualify(directory)
    else:
        with tempfile.TemporaryDirectory(prefix="crucible-ruby-") as directory:
            qualify(Path(directory))
