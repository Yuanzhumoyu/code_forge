"""实际帧与调试器跟踪必须对应，不能借用 C 调用者的 DWARF。"""
import json
import unittest
from rv32_debug import verify_forge_frame, verify_object_header


def selected(level=1, name="forge_probe", pc=0x1030):
    return "FORGE-SELECTED-FRAME:" + json.dumps(dict(level=level, name=name, pc=pc))


def frame(level, unwinder, pc):
    return f'  -> {{level={level},type=NORMAL_FRAME,unwinder="{unwinder}",pc={pc:#x},id=<not computed>}}'


class ForgeFrameTests(unittest.TestCase):
    def test_matching_frame(self):
        verify_forge_frame(selected(), frame(1, "dwarf2", 0x1030))

    def test_caller_cannot_supply_unwinder(self):
        trace = frame(0, "dwarf2", 0x2000) + "\n" + frame(1, "riscv prologue", 0x1030)
        with self.assertRaises(RuntimeError):
            verify_forge_frame(selected(), trace)

    def test_wrong_frame_or_partial_pc(self):
        for row in [frame(2, "dwarf2", 0x1030), frame(1, "dwarf2", 0x10301)]:
            with self.subTest(row=row), self.assertRaises(RuntimeError):
                verify_forge_frame(selected(), row)

    def test_unique_named_selected_frame(self):
        for value in ["", selected() + "\n" + selected(), selected(name="observer"), selected(level=True)]:
            with self.subTest(value=value), self.assertRaises(RuntimeError):
                verify_forge_frame(value, frame(1, "dwarf2", 0x1030))


class ObjectHeaderTests(unittest.TestCase):
    @staticmethod
    def header():
        import struct
        # 只检验固定头身份；其余对象内容不属于此函数。
        return b"\x7fELF\x01\x01\x01" + bytes(9) + struct.pack(
            "<HHIIIIIHHHHHH", 1, 243, 1, 0, 0, 0, 5, 52, 0, 0, 0, 0, 0)

    def test_reads_only_fixed_header(self):
        from io import BytesIO
        stream = BytesIO(self.header() + b"still unread")
        verify_object_header(stream)
        self.assertEqual(stream.read(), b"still unread")

    def test_other_target_file_kind_version_or_abi_is_not_rv32_object(self):
        from io import BytesIO
        for offset, value in [(4, 2), (5, 2), (6, 0), (16, 2), (18, 3), (20, 0), (36, 0), (40, 64)]:
            with self.subTest(offset=offset), self.assertRaises(RuntimeError):
                data = bytearray(self.header())
                data[offset] = value
                verify_object_header(BytesIO(data))

    def test_short_header_at_every_length(self):
        from io import BytesIO
        for length in range(52):
            with self.subTest(length=length), self.assertRaises(RuntimeError):
                verify_object_header(BytesIO(self.header()[:length]))


class OutputDeliveryTests(unittest.TestCase):
    """失败不是通过；同一次启动的收据必须落在被发布的那个目录。"""

    def setUp(self):
        from contextlib import ExitStack
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        import os
        import rv32_debug
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.root = Path(self.stack.enter_context(TemporaryDirectory())).resolve()
        self.fallback = self.root / 'target/tmp/rv32-debug/123'
        self.dest = self.root / 'runner temp/rv32-debug'
        self.envkey = 'FORGE_RV32_DEBUG_OUTPUT'
        self.patch = self.stack.enter_context
        self.patch(patch.dict(os.environ, {self.envkey: str(self.dest)}))
        self.patch(patch.object(rv32_debug, 'ROOT', self.root))
        self.patch(patch.object(rv32_debug.time, 'time_ns', return_value=123))
        self.patch(patch.object(rv32_debug, 'read_configuration', return_value={}))
        self.verify = self.patch(patch.object(rv32_debug, 'verify', side_effect=RuntimeError('test: no toolchain')))

    def invoke(self, *args):
        from contextlib import redirect_stdout
        from io import StringIO
        from unittest.mock import patch
        import sys
        import rv32_debug
        with patch.object(sys, 'argv', ['rv32_debug.py', *args]), redirect_stdout(StringIO()):
            rv32_debug.main()

    def failure_at(self, path, *args):
        with self.assertRaisesRegex(RuntimeError, '^test: no toolchain$'):
            self.invoke(*args)
        report = json.loads((path / 'result.json').read_bytes())
        self.assertIs(report['accepted'], False)
        self.assertEqual((report['status'], report['error'], report['cases']),
                         ('terminal', 'test: no toolchain', []))

    def test_ci_output_keeps_failure_in_upload_tree(self):
        self.failure_at(self.dest)
        self.assertFalse(self.fallback.parent.exists())

    def test_explicit_output_wins_over_ci(self):
        cli = self.root / 'chosen'
        self.failure_at(cli, '--output', str(cli))
        self.assertFalse(self.dest.exists())
        self.assertFalse(self.fallback.parent.exists())

    def test_local_default_still_uses_unique_run_name(self):
        import os
        del os.environ[self.envkey]
        self.failure_at(self.fallback)
        self.assertFalse(self.dest.exists())

    def test_second_invocation_cannot_reuse_or_overwrite_evidence(self):
        self.failure_at(self.dest)
        receipt = self.dest / 'result.json'
        original = receipt.read_bytes()
        with self.assertRaises(FileExistsError):
            self.invoke()
        self.assertEqual(receipt.read_bytes(), original)
        self.verify.assert_called_once()
