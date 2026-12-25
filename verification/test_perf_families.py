"""perf 内核对比运行器的固定用例（不调用真实编译器）。

S3 运行器 `perf/families.py` 的两条契约：

* 只测被请求的 family——没请求的不测；
* 被请求却跑不了的 family 必须留下 `unavailable` 原因，不能无声消失
  （methodology §2："缺失必须是 unavailable + 原因"）。

这两条都曾在真实运行里失效过（forge 家族整族缺席且无记录），所以用桩钉住。
"""

import hashlib
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / 'perf'))

import families

STUBBED = ('ensure_backend', '_compile_and_time', '_HARNESS_EXE')


def result(stdout=b'checksum=1\n'):
    return {'compile_secs': [1.0], 'runtime_ns': [100], 'exe': None, 'stdout': stdout,
            'error': None, 'events': False, 'event_path': None}


def identity(rustc='ok', gcc='ok'):
    rust = {'status': 'ok'} if rustc == 'ok' else {'status': rustc, 'reason': 'rustc stub'}
    gnu = ({'status': 'ok', 'path': 'gcc-stub'} if gcc == 'ok'
           else {'status': gcc, 'reason': 'gcc stub'})
    return {'tools': {'rustc': rust, 'gcc': gnu}}


class FamiliesTests(unittest.TestCase):
    def setUp(self):
        root = ROOT / 'target' / 'tmp'
        root.mkdir(parents=True, exist_ok=True)
        self._directory = tempfile.TemporaryDirectory(dir=root)
        self.workdir = Path(self._directory.name)
        self._saved = {name: getattr(families, name) for name in STUBBED}
        self._saved_measure = families.artifact_metrics.measure
        families.artifact_metrics.measure = lambda path: {}
        families._HARNESS_EXE = self.workdir / 'no-harness.exe'

    def tearDown(self):
        for name, value in self._saved.items():
            setattr(families, name, value)
        families.artifact_metrics.measure = self._saved_measure
        self._directory.cleanup()

    def run_families(self, requested, machine=identity(), **overrides):
        document = {'cases': [], 'comparisons': [], 'unavailable': []}
        options = dict(kernels=('simple_add',), opt_levels=('O2',), compile_warmup=1,
                       compile_samples=1, runtime_warmup=0, runtime_samples=1,
                       workdir=self.workdir)
        options.update(overrides)
        ok = families.run_kernels(document, tuple(requested), machine, **options)
        return document, ok

    def stub_compile(self, outputs):
        """用固定结果替换真实编译：`outputs` 是 {tag: stdout}，未列出的 family 不出结果。"""
        def fake(tag_specs, env, workdir, compile_samples, compile_warmup,
                 runtime_warmup, runtime_samples):
            return {tag: result(stdout=outputs[tag]) for tag, _ in tag_specs if tag in outputs}
        families._compile_and_time = fake

    def stub_backend(self, outcome):
        families.ensure_backend = lambda env: outcome

    def test_only_requested_families_are_measured(self):
        self.stub_backend((Path('backend-stub'), None))
        self.stub_compile({'forge': b'checksum=1\n', 'llvm': b'checksum=1\n',
                           'gcc': b'checksum=1\n'})
        document, ok = self.run_families(('forge', 'llvm'))
        self.assertEqual({case['family'] for case in document['cases']}, {'forge', 'llvm'})
        self.assertEqual(ok, 2)
        # 只有 forge/llvm 成对出现：gcc 没被请求，就不该有它的比值。
        self.assertEqual(sorted({c['a'].split('/')[0] + '/' + c['b'].split('/')[0]
                                 for c in document['comparisons']}), ['forge/llvm'])

    def test_missing_backend_is_recorded_and_llvm_is_not_implied(self):
        self.stub_backend((None, 'release backend build failed'))
        self.stub_compile({'forge': b'checksum=1\n', 'llvm': b'checksum=1\n',
                           'gcc': b'checksum=1\n'})
        document, ok = self.run_families(('forge',))
        self.assertEqual(document['cases'], [])
        self.assertEqual(ok, 0)
        self.assertEqual([item['tool'] for item in document['unavailable']], ['forge-backend'])
        self.assertIn('release backend build failed', document['unavailable'][0]['reason'])

    def test_backend_reason_without_a_cause_is_still_recorded(self):
        # 调用方只给了"没有后端"、没给原因时也要留痕，而不是让 forge 无声消失。
        document, ok = self.run_families(('forge',), backend=None)
        self.assertEqual(ok, 0)
        self.assertEqual([item['tool'] for item in document['unavailable']], ['forge-backend'])

    def test_preresolved_backend_is_reused_without_rebuilding(self):
        def unexpected(env):
            raise AssertionError('ensure_backend 不应被调用')
        families.ensure_backend = unexpected
        self.stub_compile({'forge': b'checksum=1\n'})
        document, _ = self.run_families(('forge',), backend=Path('backend-stub'))
        self.assertEqual([case['family'] for case in document['cases']], ['forge'])
        self.assertEqual(document['cases'][0]['stdout_sha256'],
                         hashlib.sha256(b'checksum=1\n').hexdigest())

    def test_checksum_disagreement_is_an_error_not_a_number(self):
        self.stub_backend((Path('backend-stub'), None))
        self.stub_compile({'forge': b'checksum=1\n', 'llvm': b'checksum=2\n'})
        document, ok = self.run_families(('forge', 'llvm'))
        self.assertEqual(ok, 0)
        self.assertEqual({case['status'] for case in document['cases']}, {'error'})
        self.assertTrue(all('checksum' in case['reason'] for case in document['cases']))
        self.assertEqual(document['comparisons'], [])

    def test_missing_toolchain_is_unavailable(self):
        document, ok = self.run_families(
            ('forge', 'llvm', 'gcc'), machine=identity(rustc='unavailable', gcc='unavailable'))
        self.assertEqual((document['cases'], ok), ([], 0))
        self.assertEqual(sorted(item['tool'] for item in document['unavailable']),
                         ['forge-backend', 'gcc', 'rustc'])

    def test_missing_disassembler_is_recorded_once(self):
        # 反汇编工具缺失是环境问题:两个用例都 ok,但 unavailable 只记一条。
        self.stub_backend((Path('backend-stub'), None))
        self.stub_compile({'forge': b'checksum=1\n', 'llvm': b'checksum=1\n'})

        def missing(path):
            raise ValueError(f'没有可用的反汇编:{path}')

        with mock.patch.object(families.artifact_metrics, 'measure', missing):
            document, ok = self.run_families(('forge', 'llvm'))
        self.assertEqual(ok, 2)
        self.assertEqual([item['tool'] for item in document['unavailable']], ['artifact-metrics'])

    def test_peer_compile_failure_leaves_no_empty_ok_case(self):
        # 一方编译失败时另一方不能带着空数据被记成 ok(那会是假数字)。
        class Proc:
            def __init__(self, code):
                self.returncode, self.stdout, self.stderr = code, b'', b'boom'

        def fake_timed(command, env, timeout=120):
            return 0.1, Proc(1 if '-Zcodegen-backend' in ' '.join(map(str, command)) else 0)

        specs = [('forge', lambda out: ['rustc', '-Zcodegen-backend=x', str(out)]),
                 ('llvm', lambda out: ['rustc', str(out)])]
        with mock.patch.object(families, '_timed', fake_timed):
            results = families._compile_and_time(specs, {}, self.workdir, 2, 1, 0, 1)
        self.assertEqual(set(results), {'forge', 'llvm'})
        self.assertTrue(all(res['error'] for res in results.values()))

    def harness_run(self, stdout):
        harness = self.workdir / 'perf-harness.exe'
        harness.write_bytes(b'')
        families._HARNESS_EXE = harness

        class Proc:
            returncode = 0
            stderr = b'compile_ns=1000\ntime_ns=2000\n'

        Proc.stdout = stdout
        return mock.patch.object(families.subprocess, 'run', return_value=Proc())

    def test_cranelift_must_agree_with_compiled_families(self):
        self.stub_compile({'llvm': b'checksum=1\n'})
        with self.harness_run(b'checksum=2\n'):
            document, ok = self.run_families(('llvm', 'cranelift'), kernels=('loop',))
        by_family = {case['family']: case['status'] for case in document['cases']}
        self.assertEqual(by_family, {'llvm': 'ok', 'cranelift': 'error'})
        self.assertEqual(ok, 1)
        self.assertIn('checksum', document['cases'][1]['reason'])

    def test_cranelift_agreeing_checksum_is_accepted(self):
        self.stub_compile({'llvm': b'checksum=1\n'})
        with self.harness_run(b'checksum=1\n'):
            document, ok = self.run_families(('llvm', 'cranelift'), kernels=('loop',))
        self.assertEqual(ok, 2)
        self.assertEqual([item['tool'] for item in document['unavailable']], [])

    def test_cranelift_without_harness_is_unavailable(self):
        document, ok = self.run_families(('cranelift',), kernels=('loop',))
        self.assertEqual((document['cases'], ok), ([], 0))
        self.assertEqual([item['tool'] for item in document['unavailable']], ['cranelift-harness'])


if __name__ == '__main__':
    unittest.main()
