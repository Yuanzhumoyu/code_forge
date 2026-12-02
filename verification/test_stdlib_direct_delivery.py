"""依赖别名、锁文件消歧与交付角色；模拟消息不算 Cargo 构建证据。"""
import json
from pathlib import Path
import tempfile
import unittest

from stdlib_artifacts import cargo_delivery, locked_target_rlibs


class DirectDeliveryTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.manifest = self.root / 'Cargo.toml'
        self.lock = self.root / 'Cargo.lock'
        self.spec = ('[workspace]\n[package]\nname="app"\nversion="0"\n'
                     '[dependencies]\nalias={package="pkg-name", version="2"}\n')
        self.policy = '[package.metadata.forge-delivery]\ntarget-rlibs="all-direct-registry"\n'
        self.source = 'registry+https://example.invalid/index'
        self.identity = self.source + '#pkg-name@2.0.0'
        self.graph = ('version=4\n[[package]]\nname="app"\nversion="0"\n'
                      'dependencies=["pkg-name 2.0.0"]\n' + ''.join(
                          f'[[package]]\nname="pkg-name"\nversion="{version}"\nsource="{self.source}"\n'
                          for version in ['1.0.0', '2.0.0']))

    def resolve(self, manifest=None, lock=None):
        self.manifest.write_text(manifest if manifest is not None else self.spec + self.policy, encoding='utf8')
        self.lock.write_text(lock if lock is not None else self.graph, encoding='utf8')
        return locked_target_rlibs(self.manifest, self.lock)

    def test_renamed_and_source_qualified_lock_edges(self):
        self.assertEqual(self.resolve(), {self.identity})
        other = 'registry+https://another.invalid/index'
        graph = self.graph.replace('pkg-name 2.0.0"', f'pkg-name 2.0.0 ({self.source})"')
        graph += f'[[package]]\nname="pkg-name"\nversion="2.0.0"\nsource="{other}"\n'
        self.assertEqual(self.resolve(lock=graph), {self.identity})

    def test_unsupported_graphs_do_not_silently_shrink_required_set(self):
        for spec in [self.spec.replace('version="2"', 'version="2",optional=true'),
                     self.spec + '[target.\'cfg(windows)\'.dependencies]\n',
                     self.spec + '[dev-dependencies]\n', self.spec + '[build-dependencies]\n',
                     self.spec.replace('version="2"', 'version="2",path="elsewhere"')]:
            with self.subTest(spec=spec):
                self.assertEqual(self.resolve(manifest=spec), set())  # 通用夹具不要求所有锁边活跃。
                with self.assertRaises(ValueError):
                    self.resolve(manifest=spec + self.policy)
        for bad in [self.graph.replace('pkg-name 2.0.0"', 'pkg-name"'),
                    self.graph.replace('pkg-name 2.0.0"', 'unknown"'),
                    self.graph.replace('registry+', 'git+'), self.graph.replace('["pkg-name 2.0.0"]', '[]')]:
            with self.subTest(lock=bad), self.assertRaises(ValueError):
                self.resolve(lock=bad)

    def test_only_a_locked_target_rlib_counts_even_if_cached(self):
        required = self.resolve()
        triple = 'test-target'
        out = self.root / 'out'
        def row(pid, kind, crate, filename):
            return dict(reason='compiler-artifact', package_id=pid, manifest_path=str(self.manifest),
                        target=dict(name='unrelated_rust_crate_name', kind=[kind], crate_types=[crate]),
                        profile=dict(opt_level='2', test=False), filenames=[str(out / filename)],
                        fresh=True, executable=None)
        app = row('app', 'bin', 'bin', triple + '/app')
        app['executable'] = app['filenames'][0]
        lib = row(self.identity, 'lib', 'lib', triple + '/x.rlib')
        def read(*deps):
            data = '\n'.join(map(json.dumps, [*deps, app, {'reason':'build-finished', 'success':True}]))
            return cargo_delivery(data, self.manifest, triple, '2', (out,), required_rlibs=required)
        self.assertTrue(read(lib)[1][0]['fresh'])
        for dep in [lib | {'package_id':self.identity.replace('@2.', '@1.')},
                    lib | {'package_id':self.identity.replace('example.invalid','other.invalid')},
                    row(self.identity, 'lib', 'lib', 'debug/x.rlib'),
                    row(self.identity, 'lib', 'lib', triple + '/x.rmeta'),
                    row(self.identity, 'proc-macro', 'proc-macro', triple + '/x.rlib'),
                    row(self.identity, 'custom-build', 'bin', triple + '/x.rlib'),
                    row(self.identity, 'lib', 'cdylib', triple + '/x.rlib')]:
            with self.subTest(dep=dep), self.assertRaisesRegex(ValueError, '未交付锁定'):
                read(dep)
        with self.assertRaisesRegex(ValueError, '未交付锁定'):
            read()
