"""原生 TLS 配置与执行验收拒绝零执行、跨宿主误调用和残缺客体证据。"""
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from native_tls_imports import CASES, execute, expand, local_path, read_targets


class NativeTlsImportsContracts(unittest.TestCase):
    def test_native_default_uses_actual_host_and_requires_linux(self):
        with patch('native_tls_imports.sys.platform', 'linux'):
            targets, _ = read_targets(None, 'vendor32-unknown-linux-gnu')
        self.assertEqual(targets[0]['target'], 'vendor32-unknown-linux-gnu')
        with patch('native_tls_imports.sys.platform', 'win32'), self.assertRaises(ValueError):
            read_targets(None, 'vendor32-pc-windows-msvc')

    def test_config_rejects_empty_duplicate_unknown_and_false_native_targets(self):
        cases = [
            'version=1\ntargets=[]',
            'version=true\ntargets=[]',
            'version=1\nextra=0\ntargets=[]',
            'version=1\n[[targets]]\ntarget="vendor16"\nexecution={kind="remote"}',
            'version=1\n[[targets]]\ntarget="../outside"\nexecution={kind="native"}',
            'version=1\n[[targets]]\ntarget="vendor16"\nexecution={kind="native"}',
            'version=1\n[[targets]]\ntarget="vendor16"\nexecution={kind="linux",config="kernel.toml",profile=true}',
            'version=1\n[[targets]]\ntarget="vendor16"\nexecution={kind="linux",config="kernel.toml",profile=0,timeout=0}',
            'version=1\n[[targets]]\ntarget="vendor16"\nrustc_arguments=["-Ccodegen-units=0"]\n'
            'execution={kind="linux",config="kernel.toml",profile=0}',
            'version=1\n' + '[[targets]]\ntarget="vendor16"\nexecution={kind="linux",config="kernel.toml",profile=0}\n' * 2,
        ]
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / 'input.toml'
            for text in cases:
                with self.subTest(text=text), patch('native_tls_imports.sys.platform', 'linux'):
                    config.write_text(text, encoding='utf-8')
                    with self.assertRaises(ValueError):
                        read_targets(config, 'different-host')

    def test_config_accepts_new_target_and_resolves_relative_environment_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / 'input.toml'
            config.write_text('version=1\n[[targets]]\ntarget="vendor16-unknown-linux-gnu"\n'
                              'sysroot="${FORGE_TLS_TEST_ROOT}/库 目录"\n'
                              'execution={kind="linux",config="kernel.toml",profile=7}', encoding='utf-8')
            targets, base = read_targets(config, 'different-host')
            with patch.dict(os.environ, {'FORGE_TLS_TEST_ROOT': 'relative tools'}):
                self.assertEqual(local_path(targets[0]['sysroot'], base),
                                 (base / 'relative tools/库 目录').resolve())
            with patch.dict(os.environ, {}, clear=True), self.assertRaises(ValueError):
                expand('${FORGE_TLS_TEST_ROOT}/linker')

    def test_linux_acceptance_requires_complete_matrix_and_real_process_evidence(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / 'linux').mkdir()
            binaries = [(f'o{opt}-cgu{units}', directory / f'o{opt}-cgu{units}') for opt, units in CASES]
            report = {'accepted': True, 'actualLinuxExecution': True, 'process': {'exit': 0, 'timeout': False},
                      'suites': [{'passed': 1} for _ in CASES], 'tests': 4,
                      'test_exits': [[name, '0'] for name, _ in binaries]}
            target = {'target': 'vendor16-linux', 'execution': {'kind': 'linux', 'config': 'kernel.toml', 'profile': 7}}
            variants = [dict(report, accepted=False), dict(report, actualLinuxExecution=False),
                        dict(report, process={'exit': 1, 'timeout': False}), dict(report, suites=[]),
                        dict(report, test_exits=report['test_exits'][:-1])]
            with patch('native_tls_imports.checked'):
                for variant in variants:
                    (directory / 'linux/result.json').write_text(json.dumps(variant), encoding='utf-8')
                    with self.subTest(variant=variant), self.assertRaises(ValueError):
                        execute(target, directory, directory, binaries, 'rustc', directory, 'lld', {})

    def test_native_zero_tests_and_truncated_events_cannot_pass(self):
        zero = '\n'.join([json.dumps({'type': 'suite', 'event': 'started', 'test_count': 0}),
                          json.dumps({'type': 'suite', 'event': 'ok', 'passed': 0, 'failed': 0, 'ignored': 0,
                                      'measured': 0, 'filtered_out': 0})])
        target = {'execution': {'kind': 'native'}}
        for text in (zero, '{"type":"suite","event":"started","test_count":1}'):
            with patch('native_tls_imports.checked', return_value=text), self.assertRaises(ValueError):
                execute(target, Path('.'), Path('.'), [('case', Path('driver'))], 'rustc', Path('.'), 'lld', {})


if __name__ == '__main__':
    unittest.main()
