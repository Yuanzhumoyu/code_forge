"""独立按gABI构造映像，核对静态入口、动态依赖闭包和32/64位大小端布局。"""
import struct
import unittest

from elf import ElfError, guest_path, inspect_image, validate_images


def image(bits=64, order='little', needed=(), interpreter=None):
    endian = '<' if order == 'little' else '>'
    wide = bits == 64
    header_size, program_size = (64, 56) if wide else (52, 32)
    entry = struct.Struct(endian + ('qQ' if wide else 'iI'))
    count = 1 + bool(needed) + (interpreter is not None)
    offset = header_size + count * program_size
    base = 0x4000
    strings = b'\0'
    names = []
    for name in needed:
        names.append(len(strings))
        strings += name.encode() + b'\0'
    dynamic_length = (len(needed) + 3) * entry.size if needed else 0
    dynamic = b''
    if needed:
        dynamic = b''.join(entry.pack(key, value) for key, value in [
            (5, base + offset + dynamic_length), (10, len(strings)),
            *[(1, name) for name in names], (0, 0)])
    payload = dynamic + (strings if needed else b'')
    loader_offset = offset + len(payload)
    if interpreter is not None:
        payload += interpreter.encode() + b'\0'
    payload += b'\x90'
    length = offset + len(payload)
    ident = b'\x7fELF' + bytes([2 if wide else 1, 1 if order == 'little' else 2, 1]) + bytes(9)
    header = struct.pack(endian + ('HHIQQQIHHHHHH' if wide else 'HHIIIIIHHHHHH'),
                         3, 21, 1, base + length - 1, header_size, 0, 0,
                         header_size, program_size, count, 0, 0, 0)

    def program(tag, at, size, flags):
        values = (tag, flags, at, base + at, 0, size, size, 1) if wide else (
            tag, at, base + at, 0, size, size, flags, 1)
        return struct.pack(endian + ('IIQQQQQQ' if wide else 'IIIIIIII'), *values)

    programs = program(1, 0, length, 5)
    if needed:
        programs += program(2, offset, dynamic_length, 4)
    if interpreter is not None:
        programs += program(3, loader_offset, len(interpreter.encode()) + 1, 4)
    return ident + header + programs + payload


class ElfTests(unittest.TestCase):
    def test_file_width_and_byte_order_control_all_tables(self):
        for bits in (32, 64):
            for order in ('little', 'big'):
                with self.subTest(bits=bits, order=order):
                    static = inspect_image(image(bits, order))
                    self.assertEqual(static['identity'], {'bits': bits, 'byte_order': order, 'machine': 21})
                    self.assertTrue(static['executable'])
                    self.assertIsNone(static['interpreter'])
                    self.assertEqual(static['needed'], [])
                    dynamic = inspect_image(image(bits, order, ['libc.so'], '/lib/loader'))
                    self.assertTrue(dynamic['executable'])
                    self.assertEqual(dynamic['needed'], ['libc.so'])
                    self.assertEqual(dynamic['interpreter'], '/lib/loader')

    def test_dependency_closure_is_explicit_and_matches_each_image(self):
        tests = {'tests/sample': inspect_image(image(32, 'big', ['libc.so'], '/lib/loader'))}
        runtime = {'lib/loader': inspect_image(image(32, 'big')),
                   'lib/libc.so': inspect_image(image(32, 'big', ['libother.so'])),
                   'lib/libother.so': inspect_image(image(32, 'big'))}
        validate_images(tests, runtime)
        # 兼容内核可以启动不同位宽的静态程序，架构约束属于每条实际动态依赖。
        validate_images({'tests/compat32': inspect_image(image(32)),
                         'tests/native64': inspect_image(image(64))}, {})
        for missing in runtime:
            with self.subTest(missing=missing), self.assertRaises(ElfError):
                validate_images(tests, {name: value for name, value in runtime.items() if name != missing})
        with self.assertRaises(ElfError):
            validate_images(tests, {**runtime, 'lib/libother.so': inspect_image(image(64, 'little'))})
        with self.assertRaises(ElfError):
            validate_images(tests, {**runtime, 'lib/loader': inspect_image(image(64, 'big'))})
        with self.assertRaises(ElfError):
            validate_images(tests, {**runtime, 'tests/sample': runtime['lib/loader']})

    def test_zero_or_outside_entry_cannot_be_a_test_or_loader(self):
        for address in (0, 0x8000):
            data = bytearray(image())
            struct.pack_into('<Q', data, 24, address)
            invalid = inspect_image(data)
            self.assertFalse(invalid['executable'])
            with self.assertRaises(ElfError):
                validate_images({'tests/sample': invalid}, {})
            with self.assertRaises(ElfError):
                validate_images({'tests/sample': inspect_image(image(interpreter='/lib/loader'))},
                                {'lib/loader': invalid})
        data = bytearray(image())
        struct.pack_into('<I', data, 64 + 4, 4)
        readonly = inspect_image(data)
        self.assertFalse(readonly['executable'])
        with self.assertRaises(ElfError):
            validate_images({'tests/sample': readonly}, {})
        validate_images({'tests/sample': inspect_image(image(needed=['libdata.so']))},
                        {'lib/libdata.so': readonly})

    def test_malformed_programs_and_dynamic_strings_are_rejected(self):
        data = image(needed=['libc.so'], interpreter='/lib/loader')
        invalid = [data[:15], data[:63], data[:-1], image(needed=['../libc.so']),
                   image(interpreter='relative/loader'), image(interpreter='/lib/../loader')]
        kind = bytearray(data)
        struct.pack_into('<H', kind, 16, 1)
        invalid.append(kind)
        strings = bytearray(data)
        # 字符串表映射必须完整位于文件载入段中，不能读取声明之外的缓冲区。
        struct.pack_into('<Q', strings, 64 + 3 * 56 + 8, 0xffff_ffff_ffff_ffff)
        invalid.append(strings)
        for value in invalid:
            with self.subTest(length=len(value)), self.assertRaises(ElfError):
                inspect_image(value)

    def test_guest_paths_have_one_canonical_spelling(self):
        self.assertEqual(guest_path('lib/loader'), 'lib/loader')
        for path in ('', '.', '/lib/loader', '../loader', 'lib/../loader', 'lib//loader',
                     'lib/./loader', 'lib\\loader', 'lib/loader\0'):
            with self.subTest(path=path), self.assertRaises(ElfError):
                guest_path(path)

    def test_function_descriptor_entry_can_be_in_a_data_segment(self):
        # 按PowerPC64 ELFv1独立构造：入口是数据段的描述符，首字指向另一代码段。
        code, descriptor = 0x4000, 0x6000
        offset = 64 + 2 * 56
        ident = b'\x7fELF' + bytes([2, 2, 1]) + bytes(9)
        header = struct.pack('>HHIQQQIHHHHHH', 2, 21, 1, descriptor, 64, 0, 1, 64, 56, 2, 0, 0, 0)
        instructions = bytes.fromhex('386000004e800020')
        data = struct.pack('>QQQ', code, 0, 0)
        programs = (struct.pack('>IIQQQQQQ', 1, 5, offset, code, 0, len(instructions), len(instructions), 1)
                    + struct.pack('>IIQQQQQQ', 1, 6, offset + len(instructions), descriptor, 0, len(data), len(data), 1))
        parsed = inspect_image(ident + header + programs + instructions + data)
        self.assertEqual(parsed['entry'], descriptor)
        self.assertTrue(parsed['executable'])
        validate_images({'tests/descriptor': parsed}, {})

    def test_named_and_direct_dependencies_preserve_gabi_order(self):
        dependencies = ['libc.so', '/usr/lib/libdirect.so', 'plugins/librelative.so', 'libc.so']
        sample = inspect_image(image(needed=dependencies))
        self.assertEqual(sample['needed'], dependencies)
        runtime = {name: inspect_image(image()) for name in
                   ('lib/libc.so', 'usr/lib/libdirect.so', 'plugins/librelative.so')}
        validate_images({'tests/sample': sample}, runtime)
        for path in ('usr/lib/libdirect.so', 'plugins/librelative.so'):
            with self.subTest(path=path), self.assertRaises(ElfError):
                validate_images({'tests/sample': sample}, {name: value for name, value in runtime.items() if name != path})

    def test_load_address_range_must_fit_the_file_width(self):
        for bits in (32, 64):
            data = bytearray(image(bits))
            # p_vaddr与p_memsz分别合法，二者相加仍不能越过目标地址空间。
            struct.pack_into('<I' if bits == 32 else '<Q', data, (52 + 8) if bits == 32 else (64 + 16), (1 << bits) - 1)
            with self.subTest(bits=bits), self.assertRaises(ElfError):
                inspect_image(data)


if __name__ == '__main__':
    unittest.main()
