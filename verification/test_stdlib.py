"""用独立配置核对Cargo目标与cfg参数的合并边界。"""
import unittest

from stdlib import build_environment, flags_for


class BuildEnvironmentTests(unittest.TestCase):
    def test_parent_job_limit_is_not_replaced_by_compiler_threads(self):
        # 调用者限制整次 Cargo 构建时，增加单包线程不能重新打开多包并发。
        parent = {'CARGO_BUILD_JOBS': '1', 'FORGE_CODEGEN_THREADS': '8'}
        env = build_environment(parent, 4)
        self.assertEqual((env['CARGO_BUILD_JOBS'], env['FORGE_CODEGEN_THREADS']), ('1', '4'))
        self.assertEqual(parent['FORGE_CODEGEN_THREADS'], '8')

    def test_no_parent_budget_defaults_to_requested_threads(self):
        env = build_environment({}, 3)
        self.assertEqual((env['CARGO_BUILD_JOBS'], env['FORGE_CODEGEN_THREADS']), ('3', '3'))


class CargoFlagsTests(unittest.TestCase):
    def test_exact_target_and_all_matching_cfgs_are_joined(self):
        configuration = {'build': {'rustflags': ['fallback']}, 'target': {
            'vendor-target': {'rustflags': ['exact']},
            'cfg(all(unix, target_pointer_width = "32"))': {'rustflags': ['narrow']},
            'cfg(any(windows, unix))': {'rustflags': ['platform']},
            'cfg(not(unix))': {'rustflags': ['other']},
        }}
        self.assertEqual(flags_for(configuration, 'vendor-target', {'unix', 'target_pointer_width="32"'}),
                         ['exact', 'narrow', 'platform'])
        self.assertEqual(flags_for(configuration, 'unknown-target', set()), ['other'])

    def test_build_fallback_and_string_flags_keep_cargo_syntax(self):
        configuration = {'build': {'rustflags': '-C panic=abort'}, 'target': {
            'vendor-target': {'rustflags': '-C opt-level=2'},
            'cfg(unix)': {'rustflags': ['-C', 'debuginfo=2']},
        }}
        self.assertEqual(flags_for(configuration, 'vendor-target', {'unix'}),
                         ['-C', 'opt-level=2', '-C', 'debuginfo=2'])
        self.assertEqual(flags_for(configuration, 'unknown-target', set()), ['-C', 'panic=abort'])


if __name__ == '__main__':
    unittest.main()
