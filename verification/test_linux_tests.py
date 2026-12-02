"""Linux 执行验收拒绝截断事件、缺测和伪装为实际执行的编译结果。"""
import json
import contextlib
import io
import linux_execution
import linux_tests
from test_elf import image
from unittest.mock import patch
import os
from pathlib import Path
import subprocess
import struct
import sys
import tempfile
import threading
import time
import unittest

from elf import ElfError, static_executable
from hva_linux import bridge_routes, check_elf, observations, swapped_observed, target_identity, verify_calls
from linux_execution import checked, decode_output, inspect_execution, inspect_resource_limits
from linux_tests import accept_events, inspect_events


def events(captured=""):
    return [
        {"type": "suite", "event": "started", "test_count": 1},
        {"type": "test", "event": "started", "name": "sample"},
        {"type": "test", "event": "ok", "name": "sample", "stdout": captured},
        {"type": "suite", "event": "ok", "passed": 1, "failed": 0,
         "ignored": 0, "measured": 0, "filtered_out": 0},
    ]


def encoded(rows):
    return "\n".join(json.dumps(row) for row in rows)


class LinuxAcceptanceTests(unittest.TestCase):
    def test_executor_exit_cannot_hide_wrong_kernel_or_failed_guest(self):
        start = 'FORGE_LINUX_TEST_KERNEL=6.12 MACHINE=vendor_machine\n'
        end = 'FORGE_LINUX_TEST_EXIT=program CODE=0 STDOUT_BYTES=0 STDERR_BYTES=0\n'
        good = start + end
        status = dict(exit=0, timeout=False)
        self.assertFalse(inspect_execution(good, 'vendor_machine', ['program'], status)[0]['validation_errors'])
        for text in [end, good + start, good.replace('vendor_machine', 'other'),
                     good.replace('CODE=0', 'CODE=7'), good + end, start]:
            with self.subTest(text=text):
                self.assertTrue(inspect_execution(text, 'vendor_machine', ['program'], status)[0]['validation_errors'])
        for status in [dict(exit=1, timeout=False), dict(exit=0, timeout=True)]:
            self.assertTrue(inspect_execution(good, 'vendor_machine', ['program'], status)[0]['validation_errors'])

    def test_output_streams_keep_binary_bytes_and_reject_missing_or_replayed_frames(self):
        start = 'FORGE_LINUX_TEST_KERNEL=6.12 MACHINE=vendor_machine\n'
        stdout = b'first\nfirst\n\nall_ok=true\n\x00\xff'
        stderr = b'FORGE_LINUX_TEST_EXIT=program CODE=0\n\xfe'
        output = 'FORGE_LINUX_TEST_OUTPUT=program STREAM=stdout OFFSET=0 HEX=' + stdout.hex() + '\n'
        errors = 'FORGE_LINUX_TEST_OUTPUT=program STREAM=stderr OFFSET=0 HEX=' + stderr.hex() + '\n'
        end = f'FORGE_LINUX_TEST_EXIT=program CODE=0 STDOUT_BYTES={len(stdout)} STDERR_BYTES={len(stderr)}\n'
        text = start + output + errors + end
        streams, exits, failures = decode_output(text, ['program'])
        self.assertFalse(failures)
        self.assertEqual(bytes(streams['program']['stdout']), stdout)
        self.assertEqual(bytes(streams['program']['stderr']), stderr)
        self.assertEqual(exits, [('program', '0')])
        for damaged in [text.replace(output, ''), text.replace(output, output + output),
                        text.replace('OFFSET=0', 'OFFSET=1'), text.replace('HEX=', 'HEX=f'),
                        text.replace('STREAM=stdout', 'STREAM=other'), text + output,
                        output + start + errors + end, text.replace(end, '')]:
            with self.subTest(damaged=damaged):
                self.assertTrue(decode_output(damaged, ['program'])[2])

    def test_resource_evidence_requires_each_kernel_limit_and_complete_recovery(self):
        policy = dict(memory_bytes=268435456, tasks=16)
        start = 'FORGE_LINUX_TEST_LIMIT=sample MEMORY=268435456 TASKS=16'
        end = 'FORGE_LINUX_TEST_RESOURCE=sample MEMORY_PEAK=4096 OOM_KILLS=0 TASK_DENIALS=1 LEFTOVER=0'
        kernel = 'FORGE_LINUX_TEST_KERNEL=fixture MACHINE=probe'
        exit_record = 'FORGE_LINUX_TEST_EXIT=sample CODE=0 STDOUT_BYTES=0 STDERR_BYTES=0'
        good = '\n'.join([kernel, start, exit_record, end])
        self.assertTrue(inspect_resource_limits(good, ['sample'], policy)['accepted'])
        self.assertTrue(inspect_resource_limits('', ['sample'], {})['accepted'])
        for text in ['', start, end, good + '\n' + end, good.replace('sample', 'other'),
                     good.replace('TASKS=16', 'TASKS=max'), good.replace('TASKS=16', 'TASKS=17'),
                     good.replace('MEMORY=268435456', 'MEMORY=268435457'),
                     good.replace('MEMORY_PEAK=4096', 'MEMORY_PEAK=0'),
                     good.replace('LEFTOVER=0', 'LEFTOVER=1')]:
            with self.subTest(text=text):
                self.assertFalse(inspect_resource_limits(text, ['sample'], policy)['accepted'])
        self.assertFalse(inspect_resource_limits(good, ['sample'], {})['accepted'])

    def test_each_limited_process_owns_one_interval_on_the_serial_channel(self):
        policy = {'tasks': 8}
        kernel = 'FORGE_LINUX_TEST_KERNEL=fixture MACHINE=probe'
        def group(name):
            return [f'FORGE_LINUX_TEST_LIMIT={name} MEMORY=max TASKS=8',
                    f'FORGE_LINUX_TEST_OUTPUT={name} STREAM=stdout OFFSET=0 HEX=ff',
                    f'FORGE_LINUX_TEST_EXIT={name} CODE=0 STDOUT_BYTES=1 STDERR_BYTES=0',
                    f'FORGE_LINUX_TEST_RESOURCE={name} MEMORY_PEAK=0 OOM_KILLS=0 TASK_DENIALS=0 LEFTOVER=0']
        a, b = group('first'), group('second')
        def check(lines):
            text = '\n'.join(lines)
            # 进程退出与输出字节仍然完全合法；验证器只能靠限额生命周期识别错序。
            names = ['first', 'second']
            execution, _ = inspect_execution(text, 'probe', names, {'exit': 0, 'timeout': False})
            self.assertEqual(execution['validation_errors'], [])
            return inspect_resource_limits(text, names, policy)['accepted']
        self.assertTrue(check([kernel, *a, *b]))
        for rows in ([a[0], kernel, *a[1:], *b], [kernel, a[1], a[0], *a[2:], *b],
                     [kernel, a[0], a[3], a[1], a[2], *b], [kernel, *a[:3], *b[:3], a[3], b[3]],
                     [kernel, *a[:2], b[0], *a[2:], *b[1:]]):
            with self.subTest(rows=rows):
                self.assertFalse(check(rows))

    def test_static_elf_contract_uses_file_width_and_byte_order(self):
        for bits in (32, 64):
            for order in ('little', 'big'):
                with self.subTest(bits=bits, order=order):
                    endian = '<' if order == 'little' else '>'
                    head_size, program_size = (52, 32) if bits == 32 else (64, 56)
                    ident = b'\x7fELF' + bytes([1 if bits == 32 else 2, 1 if order == 'little' else 2, 1]) + bytes(9)
                    header = struct.pack(endian + ('HHIIIIIHHHHHH' if bits == 32 else 'HHIQQQIHHHHHH'),
                                         2, 21, 1, 0x4000, head_size, 0, 0, head_size, program_size, 1, 0, 0, 0)
                    # 独立按ELF规范构造可执行载入段，再逐项替换为不满足客体契约的映像。
                    def image(tag=1, flags=5, payload=b'', kind=2):
                        start = head_size + program_size
                        values = (tag, start, 0x4000, 0, len(payload), len(payload), flags, 1) if bits == 32 else (
                            tag, flags, start, 0x4000, 0, len(payload), len(payload), 1)
                        result = ident + header + struct.pack(endian + ('IIIIIIII' if bits == 32 else 'IIQQQQQQ'), *values) + payload
                        return result[:16] + kind.to_bytes(2, order) + result[18:]

                    good = image(payload=b'\x00')
                    identity = {"bits": bits, "byte_order": order, "machine": 21}
                    self.assertEqual(static_executable(good), identity)
                    # 静态 PIE 也能作客体 init；ET_DYN 不能绕过有效入口／可执行段检查。
                    self.assertEqual(static_executable(image(kind=3, payload=b'\x00')), identity)
                    with self.assertRaises(ElfError):
                        static_executable(image(kind=3, flags=4, payload=b'\x00'))
                    needed = struct.pack(endian + ('iI' if bits == 32 else 'qQ'), 1, 0)
                    invalid = [good[:15], good[:head_size - 1], good[:-1], image(kind=1),
                               image(flags=4), image(tag=3, payload=b'/ld.so\x00'), image(tag=2, payload=needed)]
                    for data in invalid:
                        with self.assertRaises(ValueError):
                            static_executable(data)

    def test_live_logs_survive_process_failure_and_timeout(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            with self.assertRaises(RuntimeError):
                checked([sys.executable, "-c", "import os; os.write(2, b'failed process'); raise SystemExit(7)"],
                        directory, "failed", timeout=5)
            self.assertEqual(json.loads((directory / "failed-status.json").read_text()),
                             {"exit": 7, "timeout": False})
            self.assertEqual((directory / "failed-stderr.log").read_bytes(), b"failed process")
            errors = []

            def invoke():
                try:
                    checked([sys.executable, "-c", "import os,time; os.write(1,b'partial stdout'); "
                             "os.write(2,b'partial stderr'); time.sleep(60)"], directory, "timeout", timeout=2)
                except Exception as error:
                    errors.append(error)

            worker = threading.Thread(target=invoke)
            worker.start()
            try:
                deadline = time.monotonic() + 1.5
                output = directory / "timeout-stdout.log"
                while time.monotonic() < deadline:
                    if output.exists() and output.read_bytes() == b"partial stdout":
                        break
                    time.sleep(0.01)
                # 活跃子进程的输出必须在退出状态产生前可见，超时回收后前缀仍完整。
                self.assertEqual(output.read_bytes(), b"partial stdout")
                self.assertFalse((directory / "timeout-status.json").exists())
            finally:
                worker.join(timeout=5)
            self.assertFalse(worker.is_alive())
            self.assertEqual(len(errors), 1)
            self.assertIsInstance(errors[0], subprocess.TimeoutExpired)
            self.assertEqual((directory / "timeout-stderr.log").read_bytes(), b"partial stderr")
            status = json.loads((directory / "timeout-status.json").read_text())
            self.assertTrue(status["timeout"])
            self.assertNotEqual(status["exit"], 0)

    def test_rejects_incomplete_or_inconsistent_lifecycle(self):
        good = events()
        self.assertEqual(accept_events(encoded(good), 1)[0][0]["passed"], 1)
        invalid = [good[:-1], good[1:], good[:1] + good[2:], good[:2] + good[1:],
                   good[:3] + [dict(good[3], passed=2)],
                   [dict(good[0], test_count=2)] + good[1:],
                   good[:3] + [dict(good[3], filtered_out=1)]]
        for rows in invalid:
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                accept_events(encoded(rows), 1)

    def test_requires_real_execution_and_rejects_nested_omissions(self):
        for status in ("executed", "compiled", "checked", "unsupported", "unavailable", "failed"):
            matrix = {"version": 1, "matrix": "vendor", "cases": [
                {"name": "lane", "outcome": {"status": status}}]}
            text = encoded(events("FORGE-TEST-EVENT " + json.dumps(matrix)))
            with self.subTest(status=status):
                if status == "executed":
                    self.assertEqual(len(accept_events(text, 1, ["vendor"])[1]), 1)
                else:
                    with self.assertRaises(ValueError):
                        accept_events(text, 1, ["vendor"])
        for capture in ("SKIP: tool missing", "MATRIX-SKIP lanes", "[skip] runner"):
            with self.subTest(capture=capture), self.assertRaises(ValueError):
                accept_events(encoded(events(capture)), 1)
        with self.assertRaises(ValueError):
            accept_events(encoded(events()), 1, ["vendor"])

    def test_failure_report_retains_later_suites_and_omission_reasons(self):
        matrix = {'version': 1, 'matrix': 'required', 'cases': [
            {'name': 'fast', 'outcome': {'status': 'executed'}},
            {'name': 'wide', 'outcome': {'status': 'unsupported', 'reason': 'hardware missing'}}]}
        rows = events('FORGE-TEST-EVENT ' + json.dumps(matrix))
        rows[2].update(event='failed', stdout=rows[2]['stdout'] + '\nassertion failed')
        rows[3].update(event='failed', passed=0, failed=1)
        rows += events()
        report = inspect_events(encoded(rows), 2, ['required'])
        self.assertFalse(report['accepted'])
        self.assertEqual([suite['event'] for suite in report['suites']], ['failed', 'ok'])
        self.assertEqual(report['failed_tests'][0]['name'], 'sample')
        self.assertEqual(report['matrices'][0], matrix)
        self.assertTrue(any('hardware missing' in reason for reason in report['omissions']))
        self.assertTrue(any('required' in reason for reason in report['validation_errors']))
        ignored = [rows[0], {'type': 'test', 'event': 'ignored', 'name': 'disabled'},
                   dict(events()[-1], passed=0, ignored=1)]
        report = inspect_events(encoded(ignored), 1)
        self.assertFalse(report['accepted'])
        self.assertEqual(report['suites'][0]['ignored'], 1)

    def test_mixed_matrix_and_malformed_records_cannot_satisfy_execution(self):
        matrix = {'version': 1, 'matrix': 'required', 'cases': [
            {'name': 'one', 'outcome': {'status': 'executed'}},
            {'name': 'two', 'outcome': {'status': 'compiled'}}]}
        report = inspect_events(encoded(events('FORGE-TEST-EVENT ' + json.dumps(matrix))), 1, ['required'])
        self.assertFalse(report['accepted'])
        self.assertEqual(len(report['suites']), 1)
        report = inspect_events('{broken\n' + encoded(events()), 1)
        self.assertFalse(report['accepted'])
        self.assertEqual(report['suites'][0]['passed'], 1)
        self.assertTrue(any('第1行' in error for error in report['validation_errors']))
        for version in (True, 1.0):
            malformed = dict(matrix, version=version)
            with self.subTest(version=version):
                report = inspect_events(encoded(events('FORGE-TEST-EVENT ' + json.dumps(malformed))), 1)
                self.assertFalse(report['accepted'])

    def test_cli_rejects_missing_runtime_and_path_conflicts_before_building(self):
        from test_elf import image
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            program = directory / 'dynamic'
            program.write_bytes(image(needed=['libc.so']))
            for label, extra in (('missing-runtime', []), ('overlap', ['--input', f'tests/sample={program}'])):
                output = directory / label
                command = [sys.executable, str(Path(__file__).with_name('linux_tests.py')),
                           '--config', 'unused', '--target', 'unused', '--linker', 'unused',
                           '--sysroot', 'unused', '--test', f'sample={program}', '--output', str(output), *extra]
                completed = subprocess.run(command, capture_output=True, text=True, encoding='utf-8',
                                           env=dict(os.environ, PYTHONIOENCODING='utf-8'), timeout=10)
                with self.subTest(label=label):
                    self.assertEqual(completed.returncode, 2)
                    self.assertIn('客体映像准备失败', completed.stderr)
                    self.assertIn('缺少动态运行库' if label == 'missing-runtime' else '文件冲突', completed.stderr)
                    self.assertNotIn('Traceback', completed.stderr)
                    self.assertFalse((output / 'build-init-command.json').exists())


class ResourceChannelTests(unittest.TestCase):
    def run_frontend(self, controls=True, child_markers=False, requested=True, leftover=0, stream='stdout'):
        name = 'sample'
        limit = 'FORGE_LINUX_TEST_LIMIT=sample MEMORY=268435456 TASKS=16\n'
        usage = f'FORGE_LINUX_TEST_RESOURCE=sample MEMORY_PEAK=4096 OOM_KILLS=0 TASK_DENIALS=0 LEFTOVER={leftover}\n'
        payload = (limit + usage).encode() if child_markers else b''
        stdout = (encoded(events()) + '\n').encode() + (payload if stream == 'stdout' else b'')
        stderr = payload if stream == 'stderr' else b''
        def frame(channel, data):
            return f'FORGE_LINUX_TEST_OUTPUT={name} STREAM={channel} OFFSET=0 HEX={data.hex()}\n' if data else ''
        serial = ('FORGE_LINUX_TEST_KERNEL=fixture MACHINE=probe\n' + (limit if controls else '')
                  + frame('stdout', stdout) + frame('stderr', stderr)
                  + f'FORGE_LINUX_TEST_EXIT={name} CODE=0 STDOUT_BYTES={len(stdout)} STDERR_BYTES={len(stderr)}\n'
                  + (usage if controls else ''))
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp); out = base/'run'; kernel = base/'kernel'; kernel.write_bytes(b'unit-test')
            (base/'kernels.json').write_text(json.dumps({'kernels': [{'path': str(kernel), 'sha256': linux_execution.digest(kernel)}]}))
            config = base/'config.toml'; config.write_text('[[targets]]\ntriple="probe"\nmachine="probe"\nrunner="runner"\nrunner_args=' + json.dumps(['-kernel', str(kernel), '-initrd', '{initramfs}']))
            elf = image(); exe = base/'sample'; exe.write_bytes(elf)
            def external(cmd, directory, stage, *args):
                if stage == 'target-cfg':
                    return 'target_os="linux"\n'
                if stage == 'build-init':
                    (directory/'init').write_bytes(elf)
                    return ''
                self.assertEqual(stage, 'linux-execution')
                (directory/'linux-execution-status.json').write_text('{"exit":0,"timeout":false}')
                (directory/'linux-execution-stdout.log').write_text(serial, encoding='utf8')
                return serial
            argv = ['linux_tests.py', '--config', str(config), '--target', 'probe', '--sysroot', tmp, '--linker', 'unused',
                    '--test', f'{name}={exe}', '--output', str(out)]
            if requested:
                argv += ['--max-tasks', '16', '--max-memory-bytes', '268435456']
            with patch.object(sys, 'argv', argv), patch.object(linux_execution, 'checked', side_effect=external), contextlib.redirect_stdout(io.StringIO()):
                try:
                    linux_tests.main()
                    code = 0
                except SystemExit as exc:
                    code = exc.code
            report = json.loads((out/'result.json').read_bytes())
            self.assertEqual((out/'sample-stdout.log').read_bytes(), stdout)
            self.assertEqual((out/'sample-stderr.log').read_bytes(), stderr)
            self.assertEqual((report['tests'], report['test_exits'], code), (1, [['sample', '0']], int(not report['accepted'])))
            return report

    def test_accepts_real_control_channel_without_child_echo(self):
        result = self.run_frontend()
        self.assertTrue(result['accepted'], result['validation_errors'])
        self.assertEqual(result['resourceLimits']['usage'][0]['memory_peak'], 4096)

    def test_child_stdout_and_stderr_are_not_resource_observations(self):
        for stream in ('stdout', 'stderr'):
            with self.subTest(stream=stream):
                result = self.run_frontend(controls=False, child_markers=True, stream=stream)
                self.assertFalse(result['accepted'])
                self.assertEqual((result['resourceLimits']['limits'], result['resourceLimits']['usage']), ([], []))

    def test_unrequested_policy_ignores_program_text_but_not_control(self):
        self.assertTrue(self.run_frontend(controls=False, child_markers=True, requested=False)['accepted'])

    def test_unrequested_control_records_are_not_ignored(self):
        self.assertFalse(self.run_frontend(controls=True, requested=False)['accepted'])

    def test_limit_failure_is_not_hidden_by_successful_libtest(self):
        result = self.run_frontend(leftover=1)
        self.assertFalse(result['accepted'])
        self.assertEqual([v['leftover'] for v in result['resourceLimits']['usage']], [1])


class HvaLinuxTests(unittest.TestCase):
    kernel = 'FORGE_LINUX_TEST_KERNEL=6.12 MACHINE=aarch64\n'

    @staticmethod
    def frame(name, output, code):
        data = output.encode()
        return (f'FORGE_LINUX_TEST_OUTPUT={name} STREAM=stdout OFFSET=0 HEX={data.hex()}\n'
                f'FORGE_LINUX_TEST_EXIT={name} CODE={code} STDOUT_BYTES={len(data)} STDERR_BYTES=0\n')

    def test_distinct_callbacks_and_separate_observations(self):
        # 同一间接调用点的两个子进程不能互借观察；返回错误与回调选择错误也不是同一件事。
        rows = {key: dict(shape='Pair', call='pointer-' + key) for key in ('first', 'second')}
        text = self.kernel + self.frame('first', 'BEGIN\nPair/pointer-first arg=ok return=ok callee=ok\n', 0)
        second = 'BEGIN\nPair/pointer-second arg=ok return=bad callee=bad\n'
        identity, (a, b) = observations(text + self.frame('second', second, 17), 'aarch64', rows)
        self.assertEqual(identity, ('6.12', 'aarch64'))
        self.assertTrue(a['passed'])
        self.assertFalse(b['passed'])
        self.assertEqual((b['argument'], b['returned'], b['callee']), ('ok', 'bad', 'bad'))
        for output, code in ((second.replace('second', 'first'), 0), (second, 0),
                             (second.replace('bad', 'ok'), 17)):
            with self.subTest(output=output, code=code):
                self.assertFalse(observations(text + self.frame('second', output, code), 'aarch64', rows)[1][1]['passed'])

    def test_named_bridge_routes_and_strict_negative_observation(self):
        for swapped in (False, True):
            flags = set(bridge_routes(swapped))
            self.assertEqual(len(flags), 12)
            for shape in ('pair', 'lanes', 'nested'):
                for source, opposite in (('recv', 'alt'), ('alt', 'recv')):
                    name = f'{source}_{shape}'
                    self.assertIn('--wrap=' + name, flags)
                    self.assertIn(f'--defsym=route_{name}=enter_{opposite if swapped else source}_{shape}', flags)
        good = dict(entered=True, exit=17, stderr='', argument='ok', returned='ok', callee='bad')
        self.assertTrue(swapped_observed([good]))
        self.assertFalse(swapped_observed([]))
        for key, invalid in [('entered', False), ('exit', -1), ('exit', 0), ('stderr', 'unexpected'),
                             ('argument', 'bad'), ('returned', 'bad'), ('callee', 'ok')]:
            self.assertFalse(swapped_observed([good, dict(good, **{key: invalid})]))

    def test_target_elf_requires_the_declared_endian_and_object_role(self):
        cfg = {'target_arch="aarch64"', 'target_pointer_width="64"', 'target_os="linux"'}
        for invalid in (cfg, cfg | {'target_endian="little"', 'target_endian="big"'}):
            with self.assertRaises(ElfError):
                target_identity(invalid)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'program'
            for ei_data, endian in [(1, 'little'), (2, 'big')]:
                identity = target_identity(cfg | {f'target_endian="{endian}"'})
                header = b'\x7fELF' + bytes((2, ei_data, 1)) + bytes(9)
                for kind in (1, 2):
                    raw = header + kind.to_bytes(2, endian) + (183).to_bytes(2, endian)
                    path.write_bytes(raw)
                    check_elf(path, identity, kind)
                    for broken in (raw[:16], raw[:4] + b'\x01' + raw[5:], raw[:5] + bytes((3-ei_data,)) + raw[6:],
                                   raw[:16] + (3-kind).to_bytes(2, endian) + raw[18:], raw[:18] + bytes(2)):
                        with self.subTest(endian=endian, kind=kind, broken=broken), self.assertRaises(ElfError):
                            path.write_bytes(broken)
                            check_elf(path, identity, kind)

    def test_abnormal_exit_is_not_a_value_observation(self):
        rows = dict(case=dict(shape='Pair', call='direct'))
        text = self.kernel + self.frame('case', 'BEGIN\n', -1)
        row, = observations(text, 'aarch64', rows)[1]
        self.assertEqual((row['entered'], row['exit'], row['passed']), (True, -1, False))
        self.assertEqual((row['argument'], row['returned'], row['callee']), (None, None, None))
        for invalid in (text.replace('aarch64', 'other'), text.replace('BYTES=6', 'BYTES=5'),
                        text.split('FORGE_LINUX_TEST_EXIT')[0], text + 'FORGE_LINUX_TEST_INIT_FAILED=case\n'):
            with self.subTest(invalid=invalid), self.assertRaises(ElfError):
                observations(invalid, 'aarch64', rows)

    def test_relocations_and_indirect_branches_belong_to_the_named_caller(self):
        listing = ''.join(f'0000 <direct_{s}>:\n 0: R_AARCH64_CALL26 recv_{s}\n'
                          f'0010 <pointer_{s}>:\n 10: blr x8\n' for s in ('pair', 'lanes', 'nested'))
        verify_calls(listing)
        for wrong in (listing.replace('recv_pair', 'recv_lanes'), listing.replace('recv_pair', 'recv_pair.helper'),
                      listing.replace('10: blr x8', '10: bl alt_pair\n 14: blr x8', 1),
                      listing.replace('10: blr x8', '0014 <unrelated>:\n 14: blr x8', 1)):
            with self.subTest(wrong=wrong), self.assertRaises(ElfError):
                verify_calls(wrong)


if __name__ == "__main__":
    result = unittest.main(exit=False).result
    sys.exit(0 if result.wasSuccessful() and result.testsRun and not result.skipped else 1)
