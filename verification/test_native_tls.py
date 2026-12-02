"""动态 TLS 验证器不能接受错符号、非零模块偏移或仅有间接调用的假证据。"""
import unittest
import json
from pathlib import Path
import tempfile
from native_tls import dynamic_call, runtime_link_inputs


class DynamicCallTests(unittest.TestCase):
    def test_variable_descriptor_requires_both_symbol_identities_and_call(self):
        records = '0x10 R_AARCH64_TLSDESC_CALL forge_tls_initialized 0x0'
        linked = '0x100 R_AARCH64_TLSDESC forge_tls_initialized 0x0'
        self.assertTrue(dynamic_call('initialized', 'blr x1', records, linked))
        self.assertFalse(dynamic_call('zero', 'blr x1', records, linked))
        self.assertFalse(dynamic_call('initialized', 'nop', records, linked))
        self.assertFalse(dynamic_call('initialized', 'blr x1', '', linked))
        self.assertFalse(dynamic_call('initialized', 'blr x1', records, ''))

    def test_module_descriptor_keeps_zero_base_and_variable_offset(self):
        records = ('0x10 R_AARCH64_TLSDESC_CALL _TLS_MODULE_BASE_ 0x0\n'
                   '0x20 R_AARCH64_TLSLD_ADD_DTPREL_HI12 forge_tls_initialized 0x0')
        linked = '0x100 R_AARCH64_TLSDESC - 0x0'
        self.assertTrue(dynamic_call('initialized', 'blr x1', records, linked))
        self.assertFalse(dynamic_call('zero', 'blr x1', records, linked))
        self.assertFalse(dynamic_call('initialized', 'blr x1', records, linked.replace('0x0', '0x10')))
        self.assertFalse(dynamic_call('initialized', 'blr x1', records.splitlines()[0], linked))


class RuntimeLinkTests(unittest.TestCase):
    def test_declared_musl_libraries_do_not_gain_gnu_startup_objects(self):
        with tempfile.TemporaryDirectory() as temporary:
            libraries = Path(temporary).resolve()
            library = libraries / 'libc.so'
            library.write_bytes(b'fixture')
            configuration = dict(libraries=str(libraries), files={str(library): 'fixture-digest'},
                                 link=dict(shared_libraries=['libc.so'], startup_objects=[],
                                           rustc_arguments=['-Clink-self-contained=yes']))
            original = json.dumps(configuration)
            result = runtime_link_inputs(configuration)
            self.assertEqual(result['shared_libraries'], [str(library)])
            self.assertEqual(result['startup_objects'], [])
            self.assertEqual(result['rustc_arguments'], ['-Clink-self-contained=yes'])
            self.assertEqual(json.dumps(configuration), original)

    def test_link_inputs_reject_escape_missing_files_and_missing_provenance(self):
        with tempfile.TemporaryDirectory() as temporary:
            libraries = Path(temporary).resolve()
            (libraries / 'crt.o').write_bytes(b'fixture')
            configuration = dict(libraries=str(libraries), files={},
                                 link=dict(shared_libraries=[], startup_objects=[], rustc_arguments=[]))
            for name in ('../escape', '/lib/crt.o', 'C:/crt.o', 'lib\\crt.o', 'missing.o', 'crt.o'):
                configuration['link']['startup_objects'] = [name]
                with self.subTest(name=name), self.assertRaises(ValueError):
                    runtime_link_inputs(configuration)
            configuration['files'][str(libraries / 'crt.o')] = 'fixture-digest'
            configuration['link']['startup_objects'] = ['crt.o']
            self.assertEqual(runtime_link_inputs(configuration)['startup_objects'], [str(libraries / 'crt.o')])

    def test_link_contract_cannot_omit_fields_or_guess_defaults(self):
        for link in ({}, {'shared_libraries': []},
                     {'shared_libraries': 'libc.so', 'startup_objects': [], 'rustc_arguments': []}):
            with self.subTest(link=link), self.assertRaises(ValueError):
                runtime_link_inputs(dict(link=link))


if __name__ == '__main__':
    unittest.main()
