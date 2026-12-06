"""用独立配置核对Cargo目标与cfg参数的合并边界。"""
import json
import tempfile
from pathlib import Path
import unittest

from stdlib import build_environment, flags_for, summarize_events

ROOT = Path(__file__).resolve().parent.parent


def temporary_directory():
    """临时目录固定在仓库 target/tmp，避免 C 盘满时落到工作区根目录。"""
    root = ROOT / 'target' / 'tmp'
    root.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(dir=root)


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


class EventSummaryTests(unittest.TestCase):
    def test_events_are_summed_and_peak_is_not_summed(self):
        events = [
            {'event': 'COMPILE-DONE', 'total_us': 10, 'regalloc_us': 6, 'code_bytes': 100},
            {'event': 'COMPILE-DONE', 'total_us': 20, 'regalloc_us': 9, 'code_bytes': 200},
            {'event': 'ALLOC-SUMMARY', 'spills': 2, 'edits': 5, 'peak_live': 7},
            {'event': 'ALLOC-SUMMARY', 'spills': 3, 'edits': 4, 'peak_live': 11},
            {'event': 'EMIT-SUMMARY', 'code_bytes': 100, 'relocs': 2},
            {'event': 'EMIT-SUMMARY', 'code_bytes': 200, 'relocs': 1},
        ]
        with temporary_directory() as temporary:
            path = Path(temporary) / 'events.jsonl'
            path.write_text(''.join(json.dumps(event) + '\n' for event in events), encoding='utf-8')
            summary = summarize_events(path)
        self.assertEqual(summary['functions'], 2)
        self.assertEqual(summary['total_us'], 30)
        self.assertEqual(summary['stage_us']['regalloc_us'], 15)
        self.assertEqual(summary['code_bytes'], 300)
        self.assertEqual((summary['spills'], summary['edits'], summary['peak_live']), (5, 9, 11))
        self.assertEqual(summary['relocs'], 3)

    def test_missing_file_is_explicit_none(self):
        with temporary_directory() as temporary:
            self.assertIsNone(summarize_events(Path(temporary) / 'missing.jsonl'))


if __name__ == '__main__':
    unittest.main()
