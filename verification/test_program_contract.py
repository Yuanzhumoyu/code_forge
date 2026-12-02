"""生态程序的两个输出属于验证对象；末行标记、宿主 runner 日志不能替代程序字节。"""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import linux_program
from stdlib import check_program_output, read_program_contract


class OutputContractTests(unittest.TestCase):
    def contract(self, toml):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / 'Cargo.toml'
            path.write_text(toml, encoding='utf-8')
            return read_program_contract(path)

    def test_fixture_controls_both_streams_with_order_repeats_and_utf8(self):
        expected = self.contract('[package.metadata.forge-verification]\nstdout="重复\\n重复\\n"\nstderr="note"')
        raw = '重复\n重复\n'.encode()
        record = check_program_output(expected, raw, b'note')
        self.assertEqual(record['stdout'], {'bytes': len(raw), 'sha256': hashlib.sha256(raw).hexdigest()})
        self.assertEqual(record['stderr']['bytes'], 4)

    def test_both_implementations_printing_only_marker_cannot_pass(self):
        expected = {'stdout': b'hello\nall_ok=true\n', 'stderr': b''}
        for stream in [b'all_ok=true\n', b'hello\nall_ok=true', b'all_ok=true\nhello\n',
                       b'hello\r\nall_ok=true\r\n', b'hello\nhello\nall_ok=true\n']:
            with self.subTest(stream=stream), self.assertRaisesRegex(ValueError, 'stdout.*字节'):
                check_program_output(expected, stream, b'')
        with self.assertRaisesRegex(ValueError, 'stderr.*字节 0'):
            check_program_output(expected, expected['stdout'], b'warning')

    def test_missing_or_ambiguous_contract_cannot_default_to_silence(self):
        prefix = '[package.metadata.forge-verification]\n'
        for bad in ['', '[package]\nmetadata="bad"', prefix+'stdout=""',
                    prefix+'stdout=""\nstderr=[]', prefix+'stdout=""\nstderr=""\nunknown=0']:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.contract(bad)
        self.assertEqual(self.contract(prefix+'stdout=""\nstderr=""'), {'stdout': b'', 'stderr': b''})


class RunnerStreamsTests(unittest.TestCase):
    def test_success_forwards_only_guest_bytes_while_preserving_progress(self):
        # 用替身隔离运行器的 I/O 接口；这项检查不声称运行过 Linux。
        raw_out, raw_err = b'guest\x00\r\n', b'guest warning\n'
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            runtime = folder / 'runtime.json'
            runtime.write_text(json.dumps({'target': 'probe', 'runtime': {}}), encoding='utf-8')
            def run_image(image, cfg, profile, target, rustc, sysroot, linker, output, *rest):
                print('runner progress')
                (output / 'program-stdout.log').write_bytes(raw_out)
                (output / 'program-stderr.log').write_bytes(raw_err)
                return {'validation_errors': []}, ''
            cmd = ['linux_program', '--config', 'cfg', '--target', 'probe', '--sysroot', 'sysroot',
                   '--linker', 'cc', '--runtime-config', str(runtime), '--output', str(folder), '--program', 'program']
            out, err = io.BytesIO(), io.BytesIO()
            with (io.TextIOWrapper(out, encoding='utf8') as stdout, io.TextIOWrapper(err, encoding='utf8') as stderr,
                  patch.object(sys, 'argv', cmd), patch.object(linux_program, 'LinuxImage'),
                  patch.object(linux_program, 'run_image', side_effect=run_image),
                  contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr)):
                self.assertEqual(linux_program.main(), 0)
                stdout.flush(); stderr.flush()
                self.assertEqual((out.getvalue(), err.getvalue()), (raw_out, raw_err))
            run, = folder.glob('run-*')
            self.assertEqual((run / 'runner-progress.log').read_text(encoding='utf8'), 'runner progress\n')


if __name__ == '__main__':
    unittest.main()
