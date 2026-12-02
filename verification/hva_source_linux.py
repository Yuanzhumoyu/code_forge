"""将同一套具名／变参 HVA 源 IR 夹具交给指定 Linux 内核执行；不经 rustc FnAbi 投影。"""
import argparse
from itertools import product
import json
import os
from pathlib import Path
import re
import time

from elf import require, static_executable
from hva_linux import FIXTURE, ROOT, SHAPES, check_elf, linux_profile, target_identity, witness
from linux_execution import checked, decode_output, digest
from linux_image import LinuxImage
from toolchain import check_identity, read_identity

EXPORT = 'export_aapcs64_linux_hva_objects'
FIXTURES = ROOT / 'crates/tools/forge-tests/tests/fixtures'


def expected_cases():
    sides = ('clang_to_forge', 'forge_to_clang')
    for shape, opt, side in product(SHAPES, ('O0', 'O2'), sides):
        yield f'{opt}-{shape}-{side}'
        for pressure in ('room', 'exact', 'partial', 'exhausted'):
            yield f'{shape}-{pressure}-{opt}-{side}'


def object_dirs(stdout, stderr):
    """同时核对对象清单和内层事件；零测试、重复、拿另一个目录补齐均不可接受。"""
    expected = set(expected_cases())
    rows = re.findall(r'FORGE-HVA-OBJECTS\t([^\t\r\n]+)\t([^\t\r\n]+)', stdout)
    directories = {name: Path(path).resolve() for name, path in rows}
    require(set(directories) == expected and len(rows) == len(expected) == len(set(directories.values())),
            '对象交付名单不完整或重复')
    events = [json.loads(line.removeprefix('FORGE-TEST-EVENT ')) for line in stderr.splitlines()
              if line.startswith('FORGE-TEST-EVENT ')]
    require(len(events) == 1 and events[0]['matrix'] == EXPORT, '编译事件缺失或不唯一')
    cases = events[0]['cases']
    require(len(cases) == len(expected) and {c['name'] for c in cases} == expected and
            all(c['outcome'] == {'status': 'compiled'} for c in cases), '交付不能冒充系统执行')
    return directories


def results(text, machine, names):
    identity = re.findall(r'^FORGE_LINUX_TEST_KERNEL=(\S+) MACHINE=(\S+)\s*$', text, re.M)
    require(len(identity) == 1 and identity[0][1] == machine and 'FORGE_LINUX_TEST_INIT_FAILED=' not in text,
            '内核身份不符或 init 失败')
    streams, exits, errors = decode_output(text, names)
    require(not errors and [name for name, _ in exits] == names, f'客体退出／输出边界错误：{errors}')
    rows = {}
    for name, code in exits:
        out, err = (bytes(streams[name][k]) for k in ('stdout', 'stderr'))
        rows[name] = dict(exit=int(code), stdout=out.decode(errors='backslashreplace'),
                          stderr=err.decode(errors='backslashreplace'),
                          passed=code == '0' and out == b'BEGIN\nHVA 1\n' and not err)
    return identity[0], rows


def run(args, out, r):
    config, catalog, profile, qemu, qargs, kernel = linux_profile(args.config, args.target, args.tcg_cache_mib)
    clang, linker = (Path(config[k]).resolve() for k in ('clang', 'linker'))
    require(args.init_sha256 == digest(args.init), 'Linux init 摘要不符')
    start_source = FIXTURE / 'aarch64_linux.S'
    entry_source = FIXTURES / 'hva-linux-entry.c'
    tests = FIXTURES.parent
    sources = [args.config, args.init, args.libtest, args.rustc, clang, linker, qemu, kernel, catalog,
               start_source, entry_source, FIXTURES / 'aapcs64-hva.c', tests / 'clang_abi.rs',
               *(tests / 'common' / f'{name}.rs' for name in ('aapcs64_hva', 'aapcs64_hva_variadic', 'llvm_c_abi')),
               *(ROOT / 'verification' / f'{name}.py' for name in ('hva_source_linux', 'hva_linux', 'linux_execution',
                                                                  'linux_image', 'elf', 'toolchain')),
               ROOT / 'rustc-identity.json']
    r.update(inputs=[witness(p) for p in sources], objects={}, images={})

    def job(name, argv, timeout=90):
        return checked(list(map(str, argv)), out, name, timeout)

    check_identity(job('rustc-version', [args.rustc, '-vV']), read_identity())
    cfg = job('target-cfg', [args.rustc, '--target', args.target, '--print', 'cfg'])
    identity = r['targetElf'] = target_identity(cfg.splitlines())
    require(static_executable(args.init.read_bytes()) == identity, 'init ELF 身份不符')
    os.environ.update(FORGE_HVA_LINUX_TARGET=args.target, FORGE_LLVM_BIN=str(clang.parent))
    stdout = job('export', [args.libtest, EXPORT, '--exact', '--ignored', '--test-threads=1', '--nocapture'], 600)
    dirs = object_dirs(stdout, (out / 'export-stderr.log').read_text(encoding='utf8'))
    common = []
    for source in (start_source, entry_source):
        obj = out / (source.stem + '.o')
        job('build-' + source.stem, [clang, '--target=' + args.target, '-O2', '-ffreestanding', '-fno-builtin',
                                     '-fno-stack-protector', '-fno-pic', '-c', source, '-o', obj])
        check_elf(obj, identity, 1)
        common.append(obj)
    image = LinuxImage()
    for name in expected_cases():
        key = name.lower()
        parts = [*common, dirs[name] / 'native.o', dirs[name] / 'forge.o']
        for obj in parts:
            check_elf(obj, identity, 1)
            if str(obj) not in r['objects']:
                r['objects'][str(obj)] = witness(obj)
        exe = out / (key + '.elf')
        job('link-' + key, [linker, '--static', '--entry=_start', *parts, '-o', exe])
        check_elf(exe, identity, 2)
        image.add_program(key, exe)
        r['images'][key] = dict(case=name, objects=[str(p) for p in parts], image=witness(exe))
    image.finish(args.init)
    archive = out / 'initramfs.cpio.gz'
    image.write_archive(archive)
    r['initramfs'] = witness(archive)
    text = job('linux-execution', [qemu, *[s.replace('{initramfs}', str(archive)) for s in qargs]], 180)
    r['identity'], r['rows'] = results(text, profile['machine'], list(r['images']))
    evidence = [*r['inputs'], *r['objects'].values(), *(x['image'] for x in r['images'].values()), r['initramfs']]
    require(all(digest(x['path']) == x['sha256'] for x in evidence), '执行输入发生变化')
    r.update(matrixCompleted=True, passed=sum(v['passed'] for v in r['rows'].values()),
             accepted=all(v['passed'] for v in r['rows'].values()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('config', 'init', 'rustc', 'libtest', 'output'):
        parser.add_argument('--' + key, required=True, type=lambda v: Path(v).resolve())
    parser.add_argument('--init-sha256', required=True)
    parser.add_argument('--target', required=True)
    parser.add_argument('--tcg-cache-mib', type=int)
    args = parser.parse_args()
    out = args.output / f'source-hva-{time.time_ns()}'
    out.mkdir(parents=True, exist_ok=False)
    print(out, flush=True)
    r = dict(status='running', accepted=False, matrixCompleted=False, target=args.target)
    report = out / 'result.json'
    report.write_text(json.dumps(r), encoding='utf8')
    try:
        run(args, out, r)
    except Exception as exc:
        r['error'] = repr(exc)
        raise
    finally:
        r['status'] = 'terminal'
        report.write_text(json.dumps(r, ensure_ascii=False, indent=2) + '\n', encoding='utf8')
    return 0 if r['accepted'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
