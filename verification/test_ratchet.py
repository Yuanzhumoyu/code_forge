"""perf 棘轮检查的固定用例（不依赖外部编译器或真实基线）。"""

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / 'perf'))

import ratchet


def run_document(utc, compile_us, spills=None, host=None, toolchain=None, text_bytes=None,
                 family='forge'):
    metrics = {'compile_us': {'median': compile_us, 'n': 1}}
    if spills is not None:
        metrics['spills'] = spills
    if text_bytes is not None:
        metrics['text_bytes'] = text_bytes
    run = {'id': utc, 'utc': utc}
    if host is not None:
        run['host'] = host
    document = {
        'schema_version': 1,
        'run': run,
        'cases': [{'family': family, 'case': 'f', 'opt': 'O2', 'status': 'ok',
                   'metrics': metrics}],
    }
    if toolchain is not None:
        document['toolchain'] = toolchain
    return document


class RatchetTests(unittest.TestCase):
    def write_runs(self, documents):
        root = ROOT / 'target' / 'tmp'
        root.mkdir(parents=True, exist_ok=True)
        directory = tempfile.TemporaryDirectory(dir=root)
        paths = []
        for index, document in enumerate(documents):
            path = Path(directory.name) / f'{index}.json'
            path.write_text(json.dumps(document), encoding='utf-8')
            paths.append(path)
        return directory, paths

    def invoke(self, paths):
        with contextlib.redirect_stdout(io.StringIO()):
            return ratchet.main(['--files', *map(str, paths)])

    def test_stable_runs_pass(self):
        directory, paths = self.write_runs([
            run_document('1', 100.0), run_document('2', 101.0),
            run_document('3', 102.0), run_document('4', 103.0),
        ])
        with directory:
            self.assertEqual(self.invoke(paths), 0)

    def test_time_regression_is_flagged(self):
        directory, paths = self.write_runs([
            run_document('1', 100.0), run_document('2', 100.0),
            run_document('3', 100.0), run_document('4', 120.0),
        ])
        with directory:
            self.assertEqual(self.invoke(paths), 1)

    def test_spill_regression_is_flagged(self):
        directory, paths = self.write_runs([
            run_document('1', 100.0, spills=10),
            run_document('2', 100.0, spills=10),
            run_document('3', 100.0, spills=10),
            run_document('4', 100.0, spills=12),
        ])
        with directory:
            self.assertEqual(self.invoke(paths), 1)

    def test_tool_version_mismatch_is_excluded(self):
        # 外部编译器升级改变了指令数：身份不同，不是被测代码的回退。
        old = {'gcc': 'gcc (GCC) 15.2.0'}
        new = {'gcc': 'gcc (GCC) 16.1.0'}
        directory, paths = self.write_runs([
            *[run_document(str(index), 100.0, toolchain=old, text_bytes=100, family='gcc')
              for index in range(1, 4)],
            run_document('4', 100.0, toolchain=new, text_bytes=140, family='gcc'),
        ])
        with directory:
            self.assertEqual(self.invoke(paths), 0)

    def test_same_tool_version_still_ratchets(self):
        same = {'gcc': 'gcc (GCC) 15.2.0'}
        directory, paths = self.write_runs([
            *[run_document(str(index), 100.0, toolchain=same, text_bytes=100, family='gcc')
              for index in range(1, 4)],
            run_document('4', 100.0, toolchain=same, text_bytes=140, family='gcc'),
        ])
        with directory:
            self.assertEqual(self.invoke(paths), 1)

    def test_hosts_are_ratcheted_separately(self):
        # linux 的首份基线不能被拿去和 windows 历史比时间（跨机噪声不是回退）。
        directory, paths = self.write_runs([
            run_document('1', 100.0, host='windows-amd64-a'),
            run_document('2', 101.0, host='windows-amd64-a'),
            run_document('3', 102.0, host='windows-amd64-a'),
            run_document('4', 103.0, host='windows-amd64-a'),
            run_document('5', 400.0, host='linux-x86_64-b'),
        ])
        with directory:
            self.assertEqual(self.invoke(paths), 2)

    def test_regression_is_judged_within_its_own_host(self):
        directory, paths = self.write_runs([
            run_document('1', 100.0, host='windows-amd64-a'),
            run_document('2', 300.0, host='linux-x86_64-b'),
            run_document('3', 302.0, host='linux-x86_64-b'),
            run_document('4', 301.0, host='linux-x86_64-b'),
            run_document('5', 420.0, host='linux-x86_64-b'),
        ])
        with directory:
            self.assertEqual(self.invoke(paths), 1)

    def test_warming_up_host_reports_without_failing(self):
        # 观察期：基线不足 --min-runs 份时违规只报告，不计失败。
        directory, paths = self.write_runs([
            run_document('1', 100.0), run_document('2', 200.0),
        ])
        with directory:
            with contextlib.redirect_stdout(io.StringIO()) as out:
                code = ratchet.main(['--files', *map(str, paths), '--min-runs', '4'])
            self.assertEqual(code, 0)
            self.assertIn('PENDING', out.getvalue())

    def test_single_run_is_insufficient(self):
        directory, paths = self.write_runs([run_document('1', 100.0)])
        with directory:
            self.assertEqual(self.invoke(paths), 2)


if __name__ == '__main__':
    unittest.main()
