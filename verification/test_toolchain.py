"""拒绝相同版本号下的不同提交、错误宿主与缺失组件。"""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import sys
import unittest
from unittest.mock import patch

from toolchain import check_components, check_identity, read_identity, verify


IDENTITY = {
    "release": "1.0-nightly",
    "commit-hash": "0123456789abcdef0123456789abcdef01234567",
    "commit-date": "2026-08-31",
    "LLVM version": "23.1.0",
}


def verbose(host="vendor-target", **changes):
    fields = dict(IDENTITY, host=host)
    fields.update(changes)
    return "\n".join(f"{key}: {value}" for key, value in fields.items())


class ToolchainIdentityTests(unittest.TestCase):
    def test_full_commit_is_required_even_when_release_matches(self):
        self.assertEqual(check_identity(
            verbose(), IDENTITY),
            "vendor-target")
        # 两个编译器的短哈希相同，只有完整哈希最后一位不同。
        for changed in [{"commit-hash": IDENTITY["commit-hash"][:-1] + "8"},
                        {"host": ""}, {"release": "1.1-nightly"},
                        {"commit-date": "2026-08-30"}, {"LLVM version": "23.0.0"}]:
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                check_identity(verbose(**changed), IDENTITY)

    def test_identity_manifest_cannot_disable_required_checks(self):
        incomplete = {key: value for key, value in IDENTITY.items() if key != "commit-hash"}
        for identity in [{}, [], incomplete,
                         dict(IDENTITY, **{"commit-hash": IDENTITY["commit-hash"][:9]}),
                         dict(IDENTITY, **{"commit-date": "2026-02-30"}),
                         dict(IDENTITY, **{"LLVM version": ""})]:
            with self.subTest(identity=identity), TemporaryDirectory() as directory:
                root = Path(directory)
                (root / "rustc-identity.json").write_text(json.dumps(identity), encoding="utf-8")
                with self.assertRaises(ValueError):
                    read_identity(root)

    def test_verification_checks_selected_and_ambient_compilers_and_components(self):
        configuration = {"channel": "nightly-2026-09-01", "components": ["rust-src", "rustc-dev"]}
        installed = "rust-src\nrustc-dev-vendor-target"
        scenarios = [
            ([verbose(), verbose(), installed], None),
            ([verbose(), verbose(host="different-host")], ValueError),
            ([verbose(), verbose(**{"commit-hash": "f" * 40})], ValueError),
            ([verbose(), verbose(), "rust-src"], ValueError),
            ([RuntimeError("compiler did not start")], RuntimeError),
        ]
        with TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "rustc-identity.json").write_text(json.dumps(IDENTITY), encoding="utf-8")
            for outputs, error in scenarios:
                with self.subTest(outputs=outputs), patch("toolchain.ROOT", root), \
                        patch("toolchain.capture", side_effect=outputs) as capture:
                    if error:
                        with self.assertRaises(error):
                            verify(configuration)
                    else:
                        report = verify(configuration)
                        self.assertEqual(report["compiler"]["host"], "vendor-target")
                        self.assertEqual(report["installed_components"], installed.splitlines())
                        self.assertEqual(capture.call_args_list[0].args,
                                         ("rustup", "run", configuration["channel"], "rustc", "-vV"))
                        self.assertEqual(capture.call_args_list[1].args, ("rustc", "-vV"))
                        self.assertEqual(capture.call_args_list[2].args,
                                         ("rustup", "component", "list", "--installed",
                                          "--toolchain", configuration["channel"]))

    def test_only_installed_components_for_the_actual_host_satisfy_requirements(self):
        check_components("rust-src\nrustc-dev-vendor-target", ["rust-src", "rustc-dev"],
                         "vendor-target")
        for installed in ["rust-src", "rust-src\nrustc-dev-other-target",
                          "rust-src\nrustc-dev-vendor-target (available)"]:
            with self.assertRaises(ValueError):
                check_components(installed, ["rust-src", "rustc-dev"], "vendor-target")


if __name__ == "__main__":
    result = unittest.main(exit=False).result
    # unittest 默认允许零测试或全部 skipped 成功；正式门禁必须有真实核验。
    sys.exit(0 if result.wasSuccessful() and result.testsRun > 0 and not result.skipped else 1)
