"""从独立测试目录启动正式入口，核对真实进程退出码；内层故意失败不能泄漏为外层通过。"""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


class RequiredSuites(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)
        self.runner = self.directory / 'required_unittests.py'
        shutil.copyfile(Path(__file__).with_name(self.runner.name), self.runner)

    def module(self, name, source):
        (self.directory / (name + '.py')).write_text('import unittest\n' + source, encoding='utf-8')

    def check(self, names, exit_code, detail):
        done = subprocess.run([sys.executable, '-B', str(self.runner), *names], cwd=self.directory,
                              env=dict(os.environ, PYTHONUTF8='1'), capture_output=True, timeout=15)
        log = done.stderr.decode('utf-8')
        self.assertEqual(done.returncode, exit_code, log)
        self.assertIn(detail, log)

    def test_every_named_suite_must_run(self):
        self.module('test_one', 'class A(unittest.TestCase):\n    def test_pass(self): pass\n')
        self.module('test_two', 'class B(unittest.TestCase):\n    def test_second(self): pass\n')
        self.check(['test_one', 'test_two'], 0, 'test_second')
        self.module('test_two', '')
        self.check(['test_one', 'test_two'], 1, '没有必需用例')
        self.check(['test_one', 'test_missing'], 1, '缺少必需测试模块')

    def test_skip_expected_failure_unexpected_success_and_assertion(self):
        for decorator, assertion, detail in [('@unittest.skip("no tool")', 'pass', 'skipped=1'),
                                             ('@unittest.expectedFailure', 'self.fail()', 'expectedFailures=1'),
                                             ('@unittest.expectedFailure', 'pass', 'unexpected success'),
                                             ('', 'self.fail()', 'FAIL:')]:
            with self.subTest(detail=detail):
                self.module('test_probe', f'class A(unittest.TestCase):\n    {decorator}\n    def test_it(self): {assertion}\n')
                self.check(['test_probe'], 1, detail)

    def test_empty_duplicate_or_nonlocal_selection(self):
        for names in ([], ['test_one', 'test_one']):
            self.check(names, 1, '清单为空或重复')
        self.check(['../test_probe'], 1, '不是本地测试模块名')

    def test_import_exit_zero_is_not_an_execution(self):
        self.module('test_probe', 'raise SystemExit(0)\n')
        self.check(['test_probe'], 1, '未交付测试结果即退出')

    def test_suite_cannot_claim_tests_without_running_them(self):
        self.module('test_probe', 'class Quiet(unittest.TestSuite):\n'
                    '    def countTestCases(self): return 2\n'
                    '    def run(self, result): return result\n'
                    'def load_tests(loader, tests, pattern): return Quiet()\n')
        self.check(['test_probe'], 1, 'planned=2 ran=0')


if __name__ == '__main__':
    unittest.main()
