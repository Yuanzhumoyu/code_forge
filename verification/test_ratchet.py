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


def run_document(utc, compile_us, spills=None):
    metrics = {'compile_us': {'median': compile_us, 'n': 1}}
    if spills is not None:
        metrics['spills'] = spills
    return {
        'schema_version': 1,
        'run': {'id': utc, 'utc': utc},
        'cases': [{'family': 'forge', 'case': 'f', 'opt': 'O2', 'status': 'ok',
                   'metrics': metrics}],
    }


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

    def test_single_run_is_insufficient(self):
        directory, paths = self.write_runs([run_document('1', 100.0)])
        with directory:
            self.assertEqual(self.invoke(paths), 2)


if __name__ == '__main__':
    unittest.main()
