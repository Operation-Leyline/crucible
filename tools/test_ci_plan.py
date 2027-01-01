"""Coverage selection is a correctness gate, not only a cost optimization."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock

CONSUMERS = {"consumers"}
from ci_plan import (ALL_HOSTS, CORE_GROUPS, GROUPS, MODEL_GROUPS, SDK_GROUPS, TOOL_GROUPS, affected_groups,
                     changed_paths, onboarding_hosts, select_groups,
)


ROOT = Path(__file__).resolve().parents[1]
EVENT = {"pull_request": {"base": {"sha": "a" * 40}, "head": {"sha": "b" * 40}}}


class PlanTests(unittest.TestCase):
    def test_rust_streaming_consumer_tool_selects_its_gate(self):
        self.assertEqual(affected_groups(["tools/test-rust-streaming.py"]), {"rust", "consumers"})

    def test_stream_profile_only_changes_keep_native_and_existing_wire_gates(self):
        self.assertEqual(affected_groups(["tests/conformance/response-stream.json"]),
                         MODEL_GROUPS | CONSUMERS | {"c", "cpp", "csharp", "ruby", "php", "java", "kotlin", "r", "dart", "swift"})

    def test_r_stream_sources_select_the_r_gate(self):
        for path in ("tools/r_streaming.py", "tools/test-r.py"):
            with self.subTest(path=path):
                self.assertEqual(affected_groups([path]), {"rust", "r"})
        source = (ROOT / "tools/test-r.py").read_text(encoding="utf-8")
        self.assertIn('qualify_streaming(output / "streaming", generate, R, RSCRIPT)', source)

    def test_dart_swift_streaming_tool_selects_both_gates(self):
        self.assertEqual(affected_groups(["tools/dart_swift_streaming.py"]), {"rust", "dart", "swift"})

    def test_csharp_stream_sources_select_the_csharp_gate(self):
        # The C# gate (tools/test-csharp.py) runs the installed-package stream consumer.
        for path in ("tools/test-csharp-streaming.py", "crates/crucible-codegen-csharp/tests/Streaming.cs",
                     "crates/crucible-codegen-csharp/runtime/ResponseStream.cs"):
            with self.subTest(path=path):
                self.assertEqual(affected_groups([path]), {"rust", "csharp"})

    def test_csharp_gate_invokes_the_stream_consumer(self):
        # Selecting the C# job must execute streaming, not only the unary gate.
        source = (ROOT / "tools/test-csharp.py").read_text(encoding="utf-8")
        self.assertIn('run(sys.executable, "tools/test-csharp-streaming.py")', source)
        workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        job = workflow.split("\n  csharp:\n", 1)[1].split("\n  java:\n", 1)[0]
        self.assertIn("python tools/test-csharp.py", job)
        self.assertNotIn("CSHARP_ONLY", job)

    def test_streaming_fixture_library_selects_every_native_stream_gate(self):
        # native-stream-http wraps it: fixture modes and the producer drop counter.
        self.assertEqual(affected_groups(["tests/consumers/streaming/src/lib.rs"]),
                         {"rust", "typescript", "e2e", "consumers", "python", "go", "c", "cpp", "csharp", "r"})

    def test_sdk_test_support_keeps_representative_sdks_and_native_streams(self):
        self.assertEqual(affected_groups(["tools/sdk_test_support.py"]),
                         MODEL_GROUPS | {"c", "cpp", "csharp", "java", "kotlin"})

    def test_jvm_streaming_tool_selects_both_consumers(self):
        self.assertEqual(affected_groups(["tools/jvm_streaming.py"]), {"rust", "java", "kotlin"})

    def test_shared_native_stream_fixture_and_model_select_every_native_stream_gate(self):
        fixture = {"rust", "consumers", "python", "go", "c", "cpp", "csharp", "r"}
        self.assertEqual(affected_groups(["tests/consumers/native-stream-http/src/main.rs"]), fixture)
        self.assertEqual(affected_groups(["tests/consumers/rust-stream-client/model/model.cru"]),
                         fixture | {"ruby", "php", "java", "kotlin", "dart", "swift"})
        self.assertEqual(affected_groups(["tools/ruby_php_streaming.py"]), {"rust", "ruby", "php"})

    def test_browser_streaming_sources_select_native_browser_and_http_gates(self):
        for path in ("tools/test-streaming-browser.py", "tools/streaming-browser.mjs", "tools/requirements-browser.txt"):
            with self.subTest(path=path):
                self.assertEqual(affected_groups([path]), {"rust", "typescript", "e2e"})
        self.assertEqual(affected_groups(["tests/consumers/streaming/src/browser_fixture.rs"]),
                         {"rust", "typescript", "e2e", "consumers", "python", "go", "c", "cpp", "csharp", "r"})

    def test_shared_c_stream_runtime_and_harness_select_both_native_gates(self):
        for path in ("crates/crucible-codegen-common/runtime/response_sse.h",
                     "crates/crucible-codegen-common/src/native_streaming.rs", "tools/native_c_streaming.py"):
            self.assertTrue({"c", "cpp"} <= affected_groups([path]))

    def test_server_runtime_rename_keeps_old_and_new_paths_qualified(self):
        self.assertEqual(affected_groups(["crates/crucible/src/lib.rs"]), set(CORE_GROUPS))
        self.assertEqual(affected_groups(["crates/crucible-server-runtime-rust/src/lib.rs"]), CORE_GROUPS | CONSUMERS)
        self.assertEqual(affected_groups(["crates/crucible-api/src/lib.rs"]), CORE_GROUPS | CONSUMERS)

    def test_language_changes_keep_native_consumers_and_dependencies(self):
        for language, expected in {
            "python": {"rust", "python"},
            "java": {"rust", "java"},
            "cpp": {"rust", "cpp"},
            "kotlin": {"rust", "kotlin"},
            "go": {"rust", "go", "terraform"},
            "ts": {"rust", "typescript", "e2e"},
            "infra": {"rust", "cdk", "terraform"},
        }.items():
            with self.subTest(language=language):
                self.assertEqual(affected_groups([f"crates/crucible-codegen-{language}/src/lib.rs"]), expected)

    def test_server_changes_keep_core_http_gates(self):
        for path in (
            "crates/crucible-policy/src/lib.rs", "e2e/weather-service/src/main.rs",
        ):
            with self.subTest(path=path):
                self.assertEqual(affected_groups([path]), CORE_GROUPS)
        for path in (
            "crates/crucible-server-runtime-rust/src/lib.rs",
            "crates/crucible-wire/src/lib.rs",
            "crates/crucible-codegen-rust/src/lib.rs",
            "crates/crucible-auth/src/lib.rs",
            ".github/workflows/ci.yml", ".github/workflows/release.yml",
        ):
            with self.subTest(path=path):
                self.assertEqual(affected_groups([path]), CORE_GROUPS | CONSUMERS)
        self.assertEqual(affected_groups(["crates/crucible-cli/src/main.rs"]), CORE_GROUPS | {"service_cli"})

    def test_json_schema_export_keeps_its_rust_qualification(self):
        self.assertEqual(affected_groups(["crates/crucible-codegen-jsonschema/src/lib.rs"]), {"rust"})
        self.assertEqual(affected_groups(["crates/crucible-codegen-jsonschema/tests/golden/render-plan.schema.json"]), {"rust"})

    def test_openapi_export_keeps_its_rust_qualification(self):
        self.assertEqual(affected_groups(["crates/crucible-codegen-openapi/src/lib.rs"]), {"rust"})
        self.assertEqual(affected_groups(["crates/crucible-codegen-docs/src/lib.rs"]), {"rust", "docs_site"})
        self.assertEqual(affected_groups(["crates/crucible-explorer-assets/runtime/explorer.js"]), CORE_GROUPS | {"docs_site", "consumers"})
        self.assertEqual(affected_groups(["tools/test-docs-site.sh"]), {"rust", "docs_site"})
        self.assertEqual(affected_groups(["crates/crucible-codegen-docs/tests/golden/weather-external/describe.json"]), {"rust", "docs_site"})
        self.assertEqual(affected_groups(["crates/crucible-codegen-openapi/tests/golden/weather.openapi.json"]), {"rust"})

    def test_explorer_test_support_selects_http_gate(self):
        self.assertEqual(affected_groups(["crates/crucible-codegen-docs/tests/site/fake-dom.mjs"]), {"rust", "docs_site", "e2e"})

    def test_language_front_end_and_server_have_their_own_gates(self):
        self.assertEqual(affected_groups(["crates/crucible-lang/src/lower.rs"]), SDK_GROUPS)
        self.assertEqual(affected_groups(["crates/crucible-lsp/src/server.rs"]), {"rust"})
        self.assertEqual(affected_groups(["crates/crucible-sdk-release/src/git.rs"]), {"rust"})
        self.assertEqual(affected_groups(["crates/crucible-test/src/conformance/contract.rs"]), {"rust"})
        self.assertEqual(affected_groups(["crates/crucible-test/tests/fixture/model/library.cru"]), {"rust"})
        self.assertEqual(affected_groups(["tools/package_lsp.py"]), {"rust", "e2e"})

    def test_onboarding_paths_keep_their_gates(self):
        self.assertEqual(affected_groups(["crates/crucible-build/Cargo.toml"]), SDK_GROUPS | CONSUMERS)
        self.assertEqual(affected_groups(["crates/crucible-cli/src/starter/hello.cru"]), CORE_GROUPS | {"service_cli"})

    def test_shared_model_changes_keep_representative_native_consumers(self):
        for path in (
            "crates/crucible-ir/src/ir.rs", "crates/crucible-codegen-common/src/lib.rs",
            "tests/conformance/http.json", "Cargo.toml", "Cargo.lock",
        ):
            with self.subTest(path=path):
                self.assertEqual(affected_groups([path]), MODEL_GROUPS)

    def test_shared_output_engine_keeps_native_output_consumers(self):
        for path in (
            "crates/crucible-codegen/src/client.rs",
            "crates/crucible-codegen/src/output.rs",
            "crates/crucible-codegen/src/generator.rs",
            "crates/crucible-codegen/Cargo.toml",
            "crates/crucible-codegen/tests/adapters.rs",
            "crates/crucible-codegen/tests/weather.json",
        ):
            with self.subTest(path=path):
                self.assertEqual(affected_groups([path]), SDK_GROUPS)
        self.assertEqual(affected_groups([
            "crates/crucible-codegen/src/client.rs",
            "crates/crucible-codegen-kotlin/src/lib.rs",
        ]), SDK_GROUPS | {"kotlin"})

    def test_shared_build_helpers_keep_sdk_infrastructure_and_cli_consumers(self):
        for path in (
            "crates/crucible-build/src/lib.rs",
            "crates/crucible-build/src/sdk_builder.rs",
            "crates/crucible-build/src/cdk_sdk.rs",
            "crates/crucible-build/src/terraform_sdk.rs",
            "crates/crucible-build/src/cli_sdk.rs",
            "crates/crucible-build/src/openapi_sdk.rs",
            "crates/crucible-build/src/rust_sdk.rs",
            "crates/crucible-build/tests/outputs.rs",
            "crates/crucible-build/tests/bindings.json",
        ):
            with self.subTest(path=path):
                # A test model is not part of the surface consumers build against.
                self.assertEqual(affected_groups([path]), SDK_GROUPS if path.endswith(".json") else SDK_GROUPS | CONSUMERS)
                self.assertTrue({"cdk", "terraform", "service_cli"}.issubset(affected_groups([path])))

    def test_rust_gate_exercises_sdk_features_and_minimal_build_helpers(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)",
                              workflow.split("jobs:\n", 1)[1], re.MULTILINE | re.DOTALL))
        # all-features includes both Java build facade variants and all-clients
        # emitter parity. Minimal builds catch accidental compiler/native deps.
        self.assertIn("cargo test --all-features --locked", jobs["rust"])
        self.assertIn("cargo clippy --all-targets --all-features --locked", jobs["rust"])
        for package in ("crucible-build", "crucible-codegen"):
            self.assertIn(f"cargo check -p {package} --no-default-features --locked", jobs["rust"])

    def test_consumers_follow_the_stable_surface_and_always_run_at_release(self):
        for path in (
            "crates/crucible-build/src/lib.rs", "crates/crucible-server-runtime-rust/src/host.rs",
            "crates/crucible-wire/src/error.rs", "crates/crucible-codegen-rust/src/lib.rs",
            "crates/crucible-auth/src/principal.rs",
            # The packaged-registry consumer covers package detection and the CLI pin.
            "crates/crucible-revision/build.rs", "crates/crucible-codegen-cli/src/package.rs",
            # The Leyline SDK consumer pins this runtime through `runtime_path`.
            "crates/crucible-client-runtime-rust/src/lib.rs",
            "tests/consumers/leyline/leyline-service/src/lib.rs", "tools/test-consumers.py",
        ):
            with self.subTest(path=path):
                self.assertIn("consumers", affected_groups([path]))
        # Unrelated generators, docs and the TypeScript runtime stay out.
        for path in (
            "crates/crucible-codegen-python/src/lib.rs", "crates/crucible-codegen-ts/src/lib.rs",
            "crates/crucible-ir/src/ir.rs",
            "docs/releases.md", "CHANGELOG.md", "e2e/weather-service/src/main.rs",
        ):
            with self.subTest(path=path):
                self.assertNotIn("consumers", affected_groups([path]))
        for event in ("push", "workflow_call", "workflow_dispatch", "schedule"):
            self.assertIn("consumers", select_groups(event, {}, Mock()))
        # A fixture-only edit needs the fixture, not every HTTP gate.
        self.assertEqual(affected_groups(["tests/consumers/leyline/Cargo.toml"]), {"rust", "consumers"})

    def test_release_qualification_runs_and_requires_the_consumers_job(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)",
                              workflow.split("jobs:\n", 1)[1], re.MULTILINE | re.DOTALL))
        self.assertIn("python3 tools/test-consumers.py", jobs["consumers"])
        self.assertIn("runs-on: ${{ vars.LINUX_RUNNER || 'ubuntu-latest' }}", jobs["consumers"])
        self.assertNotIn("matrix", jobs["consumers"])
        # The aggregate cannot pass a release (full) run when consumers was skipped or failed.
        self.assertIn('results["plan"]["outputs"]["full"] == "true" and results["consumers"]["result"] != "success"', jobs["ci"])
        release = (ROOT / ".github/workflows/release.yml").read_text()
        self.assertIn("needs: [preflight, qualify, cli-artifacts, attest-cli]", release)
        self.assertIn("uses: ./.github/workflows/ci.yml", release)
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)",
                              release.split("jobs:\n", 1)[1], re.MULTILINE | re.DOTALL))
        # Only the attestation job, which runs no repository code, may mint OIDC tokens.
        self.assertIn("id-token: write", jobs["attest-cli"])
        self.assertNotIn("actions/checkout", jobs["attest-cli"])
        self.assertNotIn("id-token", jobs["publish"])
        for name in ("attest-cli", "publish"):
            self.assertIn("rm -f dist/cli/*-dist-manifest.json", jobs[name])

    def test_declared_msrv_is_compiled_and_aggregate_rejects_missing_proof(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)",
                              workflow.split("jobs:\n", 1)[1], re.MULTILINE | re.DOTALL))
        self.assertIn("toolchain: '1.88.0'", jobs["msrv"])
        self.assertIn("cargo check --workspace --all-features --all-targets --locked", jobs["msrv"])
        self.assertIn('rust-version = "1.88"', (ROOT / "Cargo.toml").read_text())
        script = jobs["ci"].split("python3 - <<'PY'\n", 1)[1].rsplit("\n          PY", 1)[0]
        script = "\n".join(line[10:] for line in script.splitlines())
        results = {
            "plan": {"result": "success", "outputs": {"tools": "false", "full": "false", "typescript": "false"}},
            "rust": {"result": "success"}, "msrv": {"result": "success"},
        }
        for status in ("success", "skipped", "failure", "cancelled"):
            with self.subTest(msrv=status):
                results["msrv"]["result"] = status
                result = subprocess.run([sys.executable, "-c", script],
                                        env={**os.environ, "RESULTS": json.dumps(results)},
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode == 0, status == "success", result.stderr)

    def test_unknown_paths_keep_all_linux_consumers(self):
        for path in ("new-generator/runtime.js", "crates/crucible-new/src/lib.rs"):
            with self.subTest(path=path):
                self.assertEqual(affected_groups([path]), GROUPS)

    def test_cross_language_models_keep_representative_consumers(self):
        for path in (
            "crates/crucible-codegen-python/tests/payload-bindings.json",
            "crates/crucible-codegen-java/tests/shared-model.json",
            "crates/crucible-codegen-kotlin/tests/fixtures/shared-model.json",
            "crates/crucible-codegen-python/tests/new-shared-model.json",
        ):
            with self.subTest(path=path):
                owner = path.split("/")[1].removeprefix("crucible-codegen-")
                self.assertEqual(affected_groups([path]), MODEL_GROUPS | {owner})

    def test_shared_changes_do_not_hide_explicit_language_changes(self):
        paths = ["Cargo.lock", "crates/crucible-codegen-kotlin/src/lib.rs"]
        for ordered in (paths, paths[::-1]):
            self.assertEqual(affected_groups(ordered), MODEL_GROUPS | {"kotlin"})

    def test_planner_only_edits_keep_contract_and_http_gates(self):
        self.assertEqual(affected_groups(["tools/ci_plan.py", "tools/test_ci_plan.py"]),
                         {"rust", "e2e"})

    def test_rust_client_still_qualifies_generated_cli(self):
        self.assertEqual(affected_groups(["crates/crucible-client-runtime-rust/src/transport.rs"]),
                         {"rust", "e2e", "service_cli", "consumers"})
        self.assertEqual(affected_groups([
            "crates/crucible-client/src/transport.rs",
            "crates/crucible-client-runtime-rust/src/transport.rs",
        ]), {"rust", "e2e", "service_cli", "consumers"})
        self.assertEqual(affected_groups(["crates/crucible-cli-runtime/src/output.rs"]),
                         {"rust", "service_cli"})

    def test_tools_and_moves_select_all_affected_groups(self):
        self.assertEqual(affected_groups(["tools/test-kotlin-multiplatform.py"]), {"rust", "kotlin"})
        self.assertEqual(affected_groups(["tools/cpp-vcpkg/vcpkg.json"]), {"rust", "c", "cpp"})
        self.assertEqual(affected_groups([
            "crates/crucible-codegen-python/src/old.rs",
            "crates/crucible-codegen-go/src/new.rs",
        ]), {"rust", "python", "go", "terraform"})
        # Golden package READMEs are generated output, not repository docs.
        self.assertEqual(affected_groups(["crates/crucible-codegen-java/tests/golden/README.md"]),
                         {"rust", "java"})

    def test_docs_only_keep_the_rust_gate(self):
        self.assertEqual(affected_groups(["README.md", "docs/framework.md"]), {"rust"})

    def test_event_policies_and_diff_failures(self):
        diff = Mock(return_value=["crates/crucible-codegen-java/src/lib.rs"])
        self.assertEqual(select_groups("pull_request", EVENT, diff), {"rust", "java"})
        diff.assert_called_once_with("a" * 40, "b" * 40)
        for name, expected in (("push", GROUPS), ("workflow_call", GROUPS),
                               ("workflow_dispatch", GROUPS), ("unknown", GROUPS)):
            self.assertEqual(select_groups(name, {}, diff), expected)
        for event in ({}, None, {"pull_request": {"base": {"sha": "--bad"}, "head": {"sha": "b" * 40}}}):
            self.assertEqual(select_groups("pull_request", event, diff), GROUPS)
        for error in (OSError("missing git"), subprocess.CalledProcessError(1, "git")):
            self.assertEqual(select_groups("pull_request", EVENT, Mock(side_effect=error)), GROUPS)

    def test_push_selects_what_changed_since_the_last_green_run(self):
        base, head = "c" * 40, "d" * 40
        push = {"after": head}
        diff = Mock(return_value=["crates/crucible-codegen-java/src/lib.rs", "README.md"])
        self.assertEqual(select_groups("push", push, diff, base), {"rust", "java"})
        diff.assert_called_once_with(base, head)
        self.assertEqual(select_groups("push", push, Mock(return_value=[]), base), {"rust"})
        # No usable base (first run, re-run, lookup failure) or a bad event selects everything.
        for event, sha in ((push, None), (push, ""), (push, "--bad"), ({}, base),
                           ({"after": "--bad"}, base), (None, base)):
            with self.subTest(event=event, base=sha):
                self.assertEqual(select_groups("push", event, diff, sha), GROUPS)
        for error in (OSError("missing git"), subprocess.CalledProcessError(1, "git")):
            self.assertEqual(select_groups("push", push, Mock(side_effect=error), base), GROUPS)
        # Only pushes use the base: manual, weekly and release runs stay complete.
        for name in ("workflow_dispatch", "workflow_call", "schedule"):
            self.assertEqual(select_groups(name, push, diff, base), GROUPS)
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        plan = workflow.split("\n  plan:\n", 1)[1].split("\n  qualification-tools:\n", 1)[0]
        self.assertIn("if: github.event_name == 'push' && github.run_attempt == '1'", plan)
        self.assertIn("event=push&status=success&per_page=1", plan)
        self.assertIn("git merge-base --is-ancestor", plan)
        self.assertIn("CI_PLAN_BASE: ${{ steps.base.outputs.sha }}", plan)
        self.assertIn("actions: read", plan)

    def test_push_runs_everything_when_workflows_actions_or_the_planner_change(self):
        base, push = "c" * 40, {"after": "d" * 40}
        for path in (".github/workflows/ci.yml", ".github/workflows/release.yml",
                     ".github/actions/sccache/action.yml", ".github/actions/qualification-tools/action.yml",
                     "tools/ci_plan.py"):
            with self.subTest(path=path):
                diff = Mock(return_value=["README.md", path])
                self.assertEqual(select_groups("push", push, diff, base), GROUPS)
        # Pull requests keep the narrower mapping; unrelated paths stay narrow on push.
        self.assertNotEqual(select_groups("pull_request", EVENT, Mock(return_value=[".github/workflows/ci.yml"])), GROUPS)
        for paths in (["tools/test_ci_plan.py"], ["crates/crucible-codegen-java/src/lib.rs", "docs/releases.md"]):
            self.assertEqual(select_groups("push", push, Mock(return_value=paths), base), affected_groups(paths))
            self.assertNotEqual(affected_groups(paths), GROUPS)

    def test_onboarding_qualifies_every_host_only_when_provisioning_changes(self):
        def hosts(*paths):
            return onboarding_hosts("pull_request", EVENT, Mock(return_value=list(paths)))
        self.assertEqual(hosts("crates/crucible-server-runtime-rust/src/lib.rs"), ["ubuntu-latest"])
        self.assertEqual(hosts("e2e/weather-service/src/main.rs", "crates/crucible-lang/bundled/crucible.errors.cru"), ["ubuntu-latest"])
        for path in ("tools/test-onboarding.py", "tools/package_starter.py",
                     "crates/crucible-cli/src/starter/hello.cru"):
            with self.subTest(path=path):
                self.assertEqual(hosts("README.md", path), ALL_HOSTS)
        self.assertEqual(onboarding_hosts("pull_request", {}, Mock()), ALL_HOSTS)
        self.assertEqual(onboarding_hosts("pull_request", EVENT, Mock(side_effect=OSError())), ALL_HOSTS)
        self.assertEqual(onboarding_hosts("push", {}, Mock()), ["ubuntu-latest"])
        for name in ("workflow_dispatch", "workflow_call"):
            self.assertEqual(onboarding_hosts(name, {}, Mock()), ALL_HOSTS)
        # The weekly run is every language, on Linux only.
        self.assertEqual(onboarding_hosts("schedule", {}, Mock()), ["ubuntu-latest"])

    def test_three_dot_diff_excludes_new_base_changes_and_keeps_deleted_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            def git(*args):
                return subprocess.check_output(["git", *args], cwd=directory).decode().strip()
            git("init", "-q")
            git("config", "user.name", "CI test")
            git("config", "user.email", "ci@example.invalid")
            source = Path(directory) / "old.py"
            source.write_text("base\n")
            git("add", ".")
            git("commit", "-qm", "base")
            fork = git("rev-parse", "HEAD")
            source.rename(Path(directory) / "new.py")
            git("add", "-A")
            git("commit", "-qm", "move")
            head = git("rev-parse", "HEAD")
            git("checkout", "-q", "--detach", fork)
            (Path(directory) / "unrelated.rs").write_text("base branch only\n")
            git("add", ".")
            git("commit", "-qm", "unrelated")
            base = git("rev-parse", "HEAD")
            previous = os.getcwd()
            try:
                os.chdir(directory)
                self.assertEqual(set(changed_paths(base, head)), {"old.py", "new.py"})
            finally:
                os.chdir(previous)

    def test_outputs_have_every_group_and_match_workflow_gates(self):
        with tempfile.TemporaryDirectory() as directory:
            event = Path(directory) / "event.json"
            event.write_text(json.dumps({}))
            output = Path(directory) / "output"
            env = dict(os.environ, GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_EVENT_PATH=str(event),
                       GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(Path(directory) / "summary"))
            subprocess.run([sys.executable, str(ROOT / "tools/ci_plan.py")],
                           env=env, check=True, capture_output=True)
            self.assertEqual(dict(line.split("=") for line in output.read_text().splitlines()),
                             {**{group: "true" for group in GROUPS}, "full": "true", "tools": "true",
                              "onboarding_hosts": json.dumps(ALL_HOSTS, separators=(",", ":"))})
            # The weekly run selects every group, on Linux only.
            output.write_text("")
            subprocess.run([sys.executable, str(ROOT / "tools/ci_plan.py")],
                           env={**env, "GITHUB_EVENT_NAME": "schedule"}, check=True, capture_output=True)
            self.assertEqual(dict(line.split("=") for line in output.read_text().splitlines()),
                             {**{group: "true" for group in GROUPS}, "full": "false", "tools": "true",
                              "onboarding_hosts": json.dumps(ALL_HOSTS[:1], separators=(",", ":"))})
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        jobs = re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)", workflow.split("jobs:\n", 1)[1],
                          re.MULTILINE | re.DOTALL)
        gate = dict(jobs)["ci"]
        seen = set()
        for job, body in jobs:
            if job in {"plan", "ci"}:
                continue
            group = re.search(r"needs\.plan\.outputs\.(\w+) == 'true'", body).group(1)
            self.assertIn(group, GROUPS)
            if job in {"rust", "msrv", "qualification-tools"}:
                self.assertIn("needs: plan", body)
            else:
                self.assertRegex(body, r"needs: \[plan, rust(?:, qualification-tools)?\]")
            self.assertIn(job, gate)
            seen.add(group)
        self.assertEqual(seen, GROUPS)

    def test_pr_platform_matrices_are_bounded_and_release_retains_every_platform(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)",
                              workflow.split("jobs:\n", 1)[1], re.MULTILINE | re.DOTALL))

        def selected_jobs(groups, full):
            selected = ["plan", "ci"]
            for name, body in jobs.items():
                if name in {"plan", "ci"}:
                    continue
                condition = re.search(r"^    if: (.+)$", body, re.MULTILINE).group(1)
                group = re.search(r"outputs\.(\w+) == 'true'", condition).group(1)
                if group not in groups or ("outputs.full == 'true'" in condition and not full):
                    continue
                # The shared tools build runs when a job that reuses it does.
                if "outputs.tools == 'true'" in condition and not (full or groups & TOOL_GROUPS):
                    continue
                matrix = re.search(r"full == 'true' && '([^']+)' \|\| '([^']+)'", body)
                if "outputs.onboarding_hosts" in body:
                    # Unrelated PRs; provisioning PRs select every host.
                    variants = ALL_HOSTS if full else ALL_HOSTS[:1]
                else:
                    variants = json.loads(matrix.group(1 if full else 2)) if matrix else [None]
                selected.extend((name, variant) for variant in variants)
            return selected

        self.assertEqual(len(selected_jobs(CORE_GROUPS, False)), 8)
        self.assertIn(("browser-streaming", None), selected_jobs(CORE_GROUPS, False))
        # Python and Go reuse one tools build instead of compiling twice.
        self.assertEqual(len(selected_jobs(MODEL_GROUPS, False)), 11)
        self.assertEqual(len(selected_jobs({"rust", "kotlin"}, False)), 7)
        # Preserve the 37 test variants (including consumers and browser) plus planner/aggregate, one tools build
        # and the release-only language server build, plus the minimum Rust compiler.
        self.assertEqual(len(selected_jobs(GROUPS, True)), 42)
        for name, variant in selected_jobs(GROUPS, False)[2:]:
            self.assertNotIn(name, {"c-windows", "cpp-windows", "swift-apple", "kotlin-android"})
            if isinstance(variant, dict):
                self.assertEqual(variant, {"os": "ubuntu-latest", "flags": ""})
        for name, variant in selected_jobs(GROUPS, False)[2:]:
            if name == "onboarding":
                self.assertEqual(variant, "ubuntu-latest")
        release = (ROOT / ".github/workflows/release.yml").read_text()
        self.assertIn("schedule:", workflow)
        self.assertNotIn("schedule:", release)
        self.assertIn("workflow_call:", workflow)
        self.assertIn("workflow_dispatch:", workflow)
        self.assertIn("workflow_dispatch:", release)
        self.assertIn("uses: ./.github/workflows/ci.yml", release)
        self.assertIn("needs: [preflight, qualify, cli-artifacts, attest-cli]", release)
        self.assertIn('-f "sha=$GITHUB_SHA"', release)
        self.assertIn("--verify-tag", release)

    def test_qualification_artifacts_are_same_run_and_built_when_reused(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)",
                              workflow.split("jobs:\n", 1)[1], re.MULTILINE | re.DOTALL))
        self.assertIn("needs.plan.outputs.tools == 'true'", jobs["qualification-tools"])
        self.assertIn("runs-on: ${{ vars.LINUX_RUNNER_2204 || 'ubuntu-22.04' }}", jobs["qualification-tools"])
        self.assertIn("qualification-tools-linux-${{ github.sha }}", jobs["qualification-tools"])
        # Re-running all jobs keeps the run and SHA, so replace its old artifact.
        upload = jobs["qualification-tools"].split("uses: actions/upload-artifact@", 1)[1]
        self.assertRegex(upload, r"(?m)^          overwrite: true$")
        action = (ROOT / ".github/actions/qualification-tools/action.yml").read_text()
        self.assertIn("qualification-tools-linux-${{ github.sha }}", action)
        self.assertNotIn("run-id:", action)
        self.assertNotIn("github-token:", action)
        self.assertIn("chmod +x", action)
        for name, body in jobs.items():
            if "uses: ./.github/actions/qualification-tools" in body:
                with self.subTest(job=name):
                    self.assertIn("needs: [plan, rust, qualification-tools]", body)
                    self.assertIn("always() && !cancelled() && needs.rust.result == 'success'", body)
                    self.assertIn("needs.qualification-tools.result == 'success' || needs.plan.outputs.tools != 'true'", body)
                    self.assertIn("if: runner.os == 'Linux' && needs.plan.outputs.tools == 'true'", body)
                    # Every job that reuses the tools makes the plan build them.
                    groups = set(re.findall(r"needs\.plan\.outputs\.(\w+) == 'true'", body)) - {"full", "tools"}
                    self.assertTrue(groups & (TOOL_GROUPS | {"typescript", "cdk"}), groups)
        self.assertIn('results["plan"]["outputs"]["tools"] == "true"', jobs["ci"])
        release = (ROOT / ".github/workflows/release.yml").read_text()
        self.assertIn("uses: ./.github/actions/qualification-tools", release)
        self.assertNotIn("cargo build", release)

    def test_runs_are_bounded_and_prs_do_not_evict_main_caches(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)",
                              workflow.split("jobs:\n", 1)[1], re.MULTILINE | re.DOTALL))
        # CI runs after merge: main runs queue and are never cancelled.
        on = workflow.split("\non:\n", 1)[1].split("\nconcurrency:", 1)[0]
        self.assertNotRegex(on, r"(?m)^  pull_request")
        self.assertIn("cancel-in-progress: false", workflow)
        # A skipped plan leaves empty outputs, so every matrix built from them
        # needs a literal fallback; fromJSON('') fails the whole run.
        for name, body in jobs.items():
            for expression in re.findall(r"fromJSON\((.*)\) \}\}", body):
                with self.subTest(job=name):
                    self.assertRegex(expression, r"\|\| '\[")
        # PR-ref caches are invisible to other PRs; saving them only evicts main's.
        save_on_main = "save-if: \"${{ github.ref == 'refs/heads/main' }}\""
        for name, body in jobs.items():
            with self.subTest(job=name):
                self.assertRegex(body, r"(?m)^    timeout-minutes: \d+$")
                self.assertEqual(len(re.findall(r"uses: Swatinem/rust-cache@", body)), body.count(save_on_main))
        self.assertIn("cache-read-only: ${{ github.ref != 'refs/heads/main' }}", jobs["kotlin-multiplatform"])


class Prose(unittest.TestCase):
    def test_prose_workflows_and_python_tests_do_not_select_every_job(self):
        # The changelog accompanies most changes; it must not select everything.
        self.assertEqual(affected_groups(["CHANGELOG.md"]), {"rust"})
        self.assertEqual(affected_groups(["docs/idl/examples/weather/model/weather.cru"]), {"rust"})
        self.assertEqual(affected_groups([".github/workflows/sdk-release.yml"]), {"rust"})
        self.assertEqual(affected_groups(["tools/test_crucible_release_notes.py"]), {"rust"})
        # Workflows the PR runs still select their own gates.
        self.assertIn("consumers", affected_groups([".github/workflows/ci.yml"]))
        # Unknown paths, and the composite actions every job uses, still
        # select everything.
        self.assertEqual(affected_groups(["somewhere/new.txt"]), set(GROUPS))
        self.assertEqual(
            affected_groups([".github/actions/qualification-tools/action.yml"]), set(GROUPS)
        )

    def test_the_shared_tools_build_runs_only_when_a_job_reuses_it(self):
        def tools(*paths):
            with tempfile.TemporaryDirectory() as directory:
                event = Path(directory) / "event.json"
                event.write_text(json.dumps(EVENT))
                output = Path(directory) / "output"
                env = dict(os.environ, GITHUB_EVENT_NAME="pull_request", GITHUB_EVENT_PATH=str(event),
                           GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(Path(directory) / "summary"),
                           PYTHONPATH=str(ROOT / "tools"))
                script = (
                    "import sys, ci_plan\n"
                    f"ci_plan.changed_paths = lambda base, head: {list(paths)!r}\n"
                    "ci_plan.main()\n"
                )
                run = subprocess.run([sys.executable, "-c", script], env=env,
                                     capture_output=True, text=True, cwd=ROOT / "tools")
                self.assertEqual(run.returncode, 0, run.stderr)
                return dict(line.split("=", 1) for line in output.read_text().splitlines())["tools"]
        self.assertEqual(tools("crates/crucible-codegen-python/src/lib.rs"), "true")
        self.assertEqual(tools("crates/crucible-codegen-ts/src/lib.rs"), "false")
        self.assertEqual(tools("crates/crucible-codegen-cdk/src/lib.rs"), "false")
        self.assertEqual(tools("CHANGELOG.md"), "false")


if __name__ == "__main__":
    unittest.main()
