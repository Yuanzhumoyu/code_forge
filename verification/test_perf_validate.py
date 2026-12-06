"""perf run-v1 校验器与工具身份探测的固定用例（不依赖外部编译器）。"""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / 'perf'))

import render as perf_render
import run as perf_run
import tool_identity
import validate


def temporary_directory():
    """临时目录固定在仓库 target/tmp，避免 C 盘满时落到工作区根目录。"""
    root = ROOT / 'target' / 'tmp'
    root.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(dir=root)


def minimal_run():
    return {
        'schema_version': 1,
        'run': {
            'id': 'test', 'utc': '2026-12-06T00:00:00Z', 'git_sha': '0' * 40,
            'dirty': False, 'host': 'windows-x86_64', 'os': 'windows', 'arch': 'x86_64',
            'cpu': 'test', 'memory_bytes': 1024,
        },
        'toolchain': {'rustc': 'rustc 1', 'python': '3.14'},
        'method': {'warmup': 0, 'samples': 1, 'statistic': 'median',
                   'comparison_statistic': 'paired median of ratios'},
        'cases': [{
            'family': 'forge', 'case': 'f', 'opt': 'O2', 'status': 'ok',
            'metrics': {'compile_us': {'median': 1.0, 'n': 1},
                        'artifact_bytes': 10, 'text_bytes': None},
        }],
        'comparisons': [],
        'unavailable': [],
    }


class ValidateTests(unittest.TestCase):
    def test_minimal_valid_document(self):
        validate.validate_run(minimal_run())

    def test_status_and_family_are_closed(self):
        for key, value in [('status', 'skipped'), ('family', 'clang')]:
            document = minimal_run()
            document['cases'][0][key] = value
            with self.subTest(key=key), self.assertRaises(validate.SchemaError):
                validate.validate_run(document)

    def test_unavailable_requires_a_reason(self):
        document = minimal_run()
        document['cases'][0]['status'] = 'unavailable'
        with self.assertRaisesRegex(validate.SchemaError, 'reason'):
            validate.validate_run(document)

    def test_distribution_requires_median_and_n(self):
        document = minimal_run()
        document['cases'][0]['metrics']['compile_us'] = {'median': 1.0}
        with self.assertRaisesRegex(validate.SchemaError, 'median/n'):
            validate.validate_run(document)

    def test_schema_version_is_fixed(self):
        document = copy.deepcopy(minimal_run())
        document['schema_version'] = 2
        with self.assertRaisesRegex(validate.SchemaError, 'schema_version'):
            validate.validate_run(document)

    def test_missing_top_level_section_is_named(self):
        document = minimal_run()
        del document['comparisons']
        with self.assertRaisesRegex(validate.SchemaError, 'comparisons'):
            validate.validate_run(document)


class CriterionParsingTests(unittest.TestCase):
    def test_estimates_are_converted_from_ns_and_keep_sample_size(self):
        original = perf_run.CRITERION
        try:
            with temporary_directory() as temporary:
                root = Path(temporary)
                directory = root / 'comparison' / 'codegen_simple_add' / 'new'
                directory.mkdir(parents=True)
                (directory / 'estimates.json').write_text('{"median":{"point_estimate":1234.0}}',
                                                          encoding='utf-8')
                (directory / 'benchmark.json').write_text(
                    '{"full_id":"comparison/codegen/simple_add"}', encoding='utf-8')
                (directory / 'sample.json').write_text(
                    json.dumps({'times': [1.0] * 31}), encoding='utf-8')
                perf_run.CRITERION = root
                cases, reason = perf_run.collect_criterion(('comparison',))
                self.assertIsNone(reason)
                self.assertEqual(len(cases), 1)
                self.assertEqual(cases[0]['case'], 'comparison/codegen/simple_add')
                self.assertEqual(cases[0]['metrics']['compile_us'], {'median': 1.234, 'n': 31})
        finally:
            perf_run.CRITERION = original

    def test_empty_directory_is_an_explicit_reason(self):
        original = perf_run.CRITERION
        try:
            with temporary_directory() as temporary:
                perf_run.CRITERION = Path(temporary)
                cases, reason = perf_run.collect_criterion(('comparison',))
                self.assertEqual(cases, [])
                self.assertTrue(reason)
        finally:
            perf_run.CRITERION = original


class RenderTests(unittest.TestCase):
    def test_render_has_one_h1_and_deterministic_table(self):
        with temporary_directory() as temporary:
            source = Path(temporary) / 'run.json'
            source.write_text(json.dumps(minimal_run()), encoding='utf-8')
            out = Path(temporary) / 'COMPARISONS.md'
            perf_render.main(['--input', str(source), '--out', str(out)])
            text = out.read_text(encoding='utf-8')
        h1 = [line for line in text.splitlines() if line.startswith('# ')]
        self.assertEqual(len(h1), 1, text)
        self.assertIn('| forge | f | O2 | 1.00 |', text)
        self.assertIn('artifact bytes', text)


class ToolIdentityTests(unittest.TestCase):
    def test_llvm_version_line_skips_org_header(self):
        text = 'LLVM (http://llvm.org/):\n  LLVM version 20.1.8\n  Optimized build.\n'
        self.assertEqual(tool_identity.version_line(text), 'LLVM version 20.1.8')
        self.assertEqual(tool_identity.version_line('GNU assembler 2.45\nlicense'), 'GNU assembler 2.45')

    def test_missing_tool_is_unavailable_with_reason(self):
        result = tool_identity.probe('definitely-not-a-real-tool-xyz')
        self.assertEqual(result['status'], 'unavailable')
        self.assertTrue(result['reason'])

    def test_machine_has_os_and_arch(self):
        machine = tool_identity.machine()
        self.assertTrue(machine['os'])
        self.assertTrue(machine['arch'])
        self.assertTrue(machine['python'])

    def test_cranelift_without_harness_is_unavailable(self):
        result = tool_identity.cranelift_declared()
        self.assertIn(result['status'], {'unavailable', 'declared'})
        if result['status'] == 'unavailable':
            self.assertTrue(result['reason'])


if __name__ == '__main__':
    unittest.main()
