"""在真实 Linux 子进程中测量 AAPCS64 HVA：不混淆固定 rustc 合同与独立 C 合同。"""
import argparse
from itertools import product
import json
from pathlib import Path
import re
import time
import tomllib

from elf import require, static_executable
from linux_execution import checked, decode_output, digest
from linux_image import LinuxImage
from toolchain import check_identity, read_identity

ROOT = Path(__file__).resolve().parent.parent
FIXTURE = ROOT / 'crates/tools/forge-rustc/tests/fixtures/linux_abi/hva_mixed'
SHAPES = ('Pair', 'DifferentLanes', 'NestedFour')
CALLS = ('direct', 'pointer-first', 'pointer-second')
COMPILERS = ('clang', 'llvm', 'forge')


def load(path):
    return json.loads(path.read_text(encoding='utf-8'))


def witness(path):
    return dict(path=str(path.resolve()), sha256=digest(path))


def group(caller, receiver):
    if caller == receiver:
        return 'self'
    return 'externalC' if 'clang' in (caller, receiver) else 'mixedRust'


def observations(text, machine, expected):
    """退出零是必要但非充分条件。即使进程异常退出，也不能拿另一个进程的输出补足。"""
    identities = re.findall(r'^FORGE_LINUX_TEST_KERNEL=(\S+) MACHINE=(\S+)\s*$', text, re.M)
    require(len(identities) == 1 and identities[0][1] == machine, 'Linux 内核身份不符')
    require('FORGE_LINUX_TEST_INIT_FAILED=' not in text, 'Linux init 执行失败')
    streams, exits, errors = decode_output(text, list(expected))
    require(not errors and [name for name, _ in exits] == list(expected), f'退出或输出边界不完整：{errors}')
    result = []
    for name, code in exits:
        row = expected[name]
        output = bytes(streams[name]['stdout'])
        error = bytes(streams[name]['stderr'])
        label = row['shape'] + '/' + row['call']
        match = re.fullmatch(rb'BEGIN\n' + re.escape(label.encode()) +
                             rb' arg=(ok|bad) return=(ok|bad) callee=(ok|bad)\n', output)
        fields = [v.decode() for v in match.groups()] if match else [None] * 3
        result.append(dict(**row, process=name, exit=int(code), entered=output.startswith(b'BEGIN\n'),
                           argument=fields[0], returned=fields[1], callee=fields[2],
                           stdout=output.decode(errors='backslashreplace'), stderr=error.decode(errors='backslashreplace'),
                           passed=code == '0' and fields == ['ok'] * 3 and not error))
    return identities[0], result


def verify_calls(disassembly):
    """间接分支必须在传指针的那个函数体内；邻近函数或 memcpy 调用不能充当证据。"""
    bodies = dict(re.findall(r'(?m)^[\t ]*[\da-fA-F]+ <([^>]+)>:\n([\s\S]*?)(?=^[\t ]*[\da-fA-F]+ <|\Z)', disassembly))
    for suffix in ('pair', 'lanes', 'nested'):
        reloc = r'(?m)\bR_AARCH64_(?:CALL26|JUMP26)[\t ]+recv_' + suffix + r'[\t ]*$'
        require(re.search(reloc, bodies.get('direct_' + suffix, '')), '缺直接调用重定位：' + suffix)
        body = bodies.get('pointer_' + suffix, '')
        require(re.search(r'\b(?:blr|br)\s+x\d+\b', body) and
                not re.search(r'\b(?:alt|recv)_\w+', body), '函数指针未独立执行：' + suffix)


def bridge_routes(swapped):
    """链接清单是显式类型入口的路由表，不从未知函数指针猜生产者。负对照只换回调身份。"""
    flags = []
    for shape in ('pair', 'lanes', 'nested'):
        for source, other in (('recv', 'alt'), ('alt', 'recv')):
            entry = f'{source}_{shape}'
            destination = f'{other if swapped else source}_{shape}'
            flags.extend(['--wrap=' + entry, f'--defsym=route_{entry}=enter_{destination}'])
    return flags


def swapped_observed(rows):
    # 进程崩溃、返回数据损坏或没有执行第二个回调都不能满足置换负对照。
    return bool(rows) and all(x['entered'] and x['exit'] == 17 and not x['stderr'] and
                              (x['argument'], x['returned'], x['callee']) == ('ok', 'ok', 'bad') for x in rows)


def target_identity(cfg):
    """启动器属于 AArch64 LP64 Linux；从实际 rustc 目标读端序，不从 triple 拼写猜。"""
    require({'target_os="linux"', 'target_arch="aarch64"', 'target_pointer_width="64"'}.issubset(cfg),
            '启动器与目标不符')
    orders = [x for x in ('little', 'big') if f'target_endian="{x}"' in cfg]
    require(len(orders) == 1, '目标端序缺失或冲突')
    return dict(bits=64, byte_order=orders[0], machine=183)


def check_elf(path, identity, kind):
    # 先按 ELF 自带的 EI_DATA 读取 e_type/e_machine，再与 rustc 目标核对。
    # A64 指令字编码相同，并不代表 ELF 元数据或用户数据也同端序。
    with path.open('rb') as stream:
        h = stream.read(20)
    require(len(h) == 20 and h[:4] == b'\x7fELF' and h[6] == 1, f'无效 ELF 标识：{path}')
    order = {1: 'little', 2: 'big'}.get(h[5])
    require(order is not None and {1: 32, 2: 64}.get(h[4]) == identity['bits'] and order == identity['byte_order'],
            f'ELF 位宽或端序与目标不符：{path}')
    require(int.from_bytes(h[16:18], order) == kind and int.from_bytes(h[18:20], order) == identity['machine'],
            f'ELF 类型或机器与目标不符：{path}')


def profile_for(profiles, target):
    matches = [p for p in profiles if p['triple'] == target]
    require(len(matches) == 1, '需要唯一的 Linux 执行配置：' + target)
    return matches[0]


def linux_profile(config_path, target, tcg_cache_mib):
    """由同一目录验证真实内核；源 IR 与 rustc 合同不共享被测代码。"""
    config = tomllib.loads(config_path.read_text(encoding='utf8'))
    catalog = ROOT / 'verification/linux-abi-targets.toml'
    profile = profile_for(config['targets'], target)
    declared = profile_for(tomllib.loads(catalog.read_text(encoding='utf8'))['targets'], target)
    # 当前启动汇编实现 AArch64 Linux LP64 UAPI；适用性必须由真实编译目标确认。
    require(profile['machine'] == declared['machine'], '执行配置与内核清单的机器身份不符')
    qemu = Path(profile['runner'])
    qargs = list(profile['runner_args'])
    kernel = Path(qargs[qargs.index('-kernel') + 1])
    require(digest(kernel) == declared['kernel_sha256'], '内核摘要不符')
    if tcg_cache_mib is not None:
        # 只约束宿主翻译缓存，不改客体 RAM、机器或编译选项。
        index = qargs.index('-accel') + 1
        require(qargs[index] == 'tcg' and tcg_cache_mib > 0, '需要未覆盖的 TCG 配置和正数 MiB')
        qargs[index] = f'tcg,tb-size={tcg_cache_mib}'
    return config, catalog, profile, qemu, qargs, kernel


def run(args, out, r):
    config, catalog, profile, qemu, qargs, kernel = linux_profile(args.config, args.target, args.tcg_cache_mib)
    target = args.target
    clang, linker = (Path(config[k]).resolve() for k in ('clang', 'linker'))
    cfg = load(args.sysroot_config)
    require(cfg['target'] == target, 'sysroot 目标不符')
    sysroot = Path(cfg['sysroot'])
    libraries = {Path(k): v for k, v in cfg['files'].items() if Path(k).is_relative_to(sysroot)}
    require(libraries and all(digest(p) == v for p, v in libraries.items()), 'sysroot 文件身份不符')
    require(digest(args.init) == args.init_sha256, 'Linux init 来源不符')
    sources = [*sorted(FIXTURE.iterdir()), Path(__file__), catalog, args.backend, args.init, args.config,
               args.sysroot_config, args.rustc, args.objdump, kernel, clang, linker, qemu,
               *(ROOT / 'verification' / f'{name}.py' for name in ('linux_execution', 'linux_image', 'elf', 'toolchain')),
               ROOT / 'rustc-identity.json']
    r.update(inputs=[witness(p) for p in sources], sysrootFilesChecked=len(libraries), objects={}, images={})

    def job(name, command, timeout=90):
        return checked(list(map(str, command)), out, name, timeout)

    version = job('rustc-version', [args.rustc, '-vV'])
    check_identity(version, read_identity())
    require(version.strip() == cfg['compiler'].strip(), 'rustc 与 sysroot 不符')
    target_cfg = job('target-cfg', [args.rustc, '--target', target, '--print', 'cfg']).splitlines()
    identity = r['targetElf'] = target_identity(target_cfg)
    # init 也可以是静态 PIE；已有完整的入口和动态依赖核验，不强制 ET_EXEC。
    require(static_executable(args.init.read_bytes()) == identity, 'Linux init 与目标 ELF 身份不符')

    def cc(tag, file, flags=(), opt=0):
        obj = out / (tag + '.o')
        job(tag, [clang, '--target=' + target, '-ffreestanding', '-fno-builtin', '-fno-stack-protector',
                  '-fno-pic', '-fno-pie', '-std=c23', '-Wall', '-Wextra', '-Werror', f'-O{opt}',
                  *flags, '-c', FIXTURE / file, '-o', obj])
        return obj

    start = out / 'start.o'
    job('assemble', [clang, '--target=' + target, '-c', FIXTURE / 'aarch64_linux.S', '-o', start])
    common = [start, cc('driver', 'driver.c'), cc('linux', 'linux.c'), cc('memory', 'memory.c')]
    for obj in common:
        check_elf(obj, identity, 1)
    image = LinuxImage()
    expected = {}
    r['objects'].update({p.name: witness(p) for p in common})
    adapted = args.boundary != 'native'
    roles = ('caller', 'receiver', 'bridge_in', 'bridge_out') if adapted else ('caller', 'receiver')
    for opt in (0, 2):
        objects = {}
        for compiler, role in product(COMPILERS, roles):
            tag = f'{compiler}-{role}-o{opt}'
            obj = out / (tag + '.o')
            caller = role == 'caller'
            bridge = role.startswith('bridge_')
            if compiler == 'clang':
                flags = ['-DCALLER'] if caller else (['-DBRIDGE_IN'] if role == 'bridge_in' else [])
                cc(tag, 'bridge.c' if bridge else 'edge.c', flags, opt)
            else:
                backend = ['-Zcodegen-backend=' + str(args.backend)] if compiler == 'forge' else []
                cfgs = (['--cfg', 'hva_bridge', '--cfg', role] if bridge else (['--cfg', 'caller'] if caller else []))
                job(tag, [args.rustc, '--target', target, '--sysroot', sysroot, '--edition=2024', '--crate-type=lib',
                          '--crate-name', 'mixed_' + role, '-Cpanic=abort', '-Cdebug-assertions=off', f'-Copt-level={opt}',
                          '-Ccodegen-units=1', '-Crelocation-model=static', *backend, *cfgs,
                          FIXTURE / 'edge.rs', '--emit=obj=' + str(obj)])
            check_elf(obj, identity, 1)
            if caller:
                verify_calls(job('dis-' + tag, [args.objdump, '-dr', obj]))
            objects[compiler, role] = obj
            r['objects'][obj.name] = witness(obj)
        for a, b in product(COMPILERS, repeat=2):
            tag = f'{a}-to-{b}-o{opt}'
            elf = out / (tag + '.elf')
            parts = [*common, objects[a, 'caller'], objects[b, 'receiver']]
            flags = []
            if adapted:
                parts.extend([objects[a, 'bridge_in'], objects[b, 'bridge_out']])
                flags = bridge_routes(args.boundary == 'swapped-bridge')
            job('link-' + tag, [linker, '--static', '--gc-sections', '--entry=_start', *flags, *parts, '-o', elf])
            check_elf(elf, identity, 2)
            r['images'][tag] = dict(image=witness(elf), objects=[p.name for p in parts])
            for i, (shape, call) in enumerate(product(SHAPES, CALLS)):
                name = f'{tag}-{i}'
                image.add_program(name, elf, (str(i),))
                expected[name] = dict(caller=a, receiver=b, group=group(a, b), opt=opt, shape=shape, call=call)
    image.finish(args.init)
    archive = out / 'initramfs.cpio.gz'
    image.write_archive(archive)
    r['initramfs'] = witness(archive)
    text = job('linux-execution', [qemu, *[s.replace('{initramfs}', str(archive)) for s in qargs]], 180)
    r['identity'], r['rows'] = observations(text, profile['machine'], expected)
    artifacts = [*r['inputs'], *r['objects'].values(), *(v['image'] for v in r['images'].values()), r['initramfs']]
    require(all(digest(Path(w['path'])) == w['sha256'] for w in artifacts) and
            all(digest(p) == h for p, h in libraries.items()), '运行期间实物发生变化')
    groups = {}
    for name in ('self', 'mixedRust', 'externalC'):
        rows = [x for x in r['rows'] if x['group'] == name]
        groups[name] = dict(passed=sum(x['passed'] for x in rows), total=len(rows))
    passed = all(x['passed'] for x in r['rows'])
    r.update(groups=groups, matrixCompleted=True, accepted=passed and args.boundary != 'swapped-bridge',
             nativeAbiAccepted=passed and not adapted,
             negativeControlMatched=args.boundary == 'swapped-bridge' and swapped_observed(r['rows']))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('config', 'sysroot-config', 'backend', 'rustc', 'objdump', 'init', 'output'):
        parser.add_argument('--' + key, type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument('--tcg-cache-mib', type=int, help='可选：仅收紧宿主 QEMU 翻译缓存')
    parser.add_argument('--boundary', choices=('native', 'typed-bridge', 'swapped-bridge'), default='native',
                        help='原始按值边界、两侧显式适配、或仅交换回调身份的负对照')
    parser.add_argument('--init-sha256', required=True)
    parser.add_argument('--target', required=True)
    args = parser.parse_args()
    out = args.output / f'linux-hva-{time.time_ns()}'
    out.mkdir(parents=True, exist_ok=False)
    print(out, flush=True)
    r = dict(status='running', matrixCompleted=False, accepted=False, nativeAbiAccepted=False, boundary=args.boundary, target=args.target)
    report = out / 'result.json'
    report.write_text(json.dumps(r, indent=2), encoding='utf8')
    try:
        run(args, out, r)
    except Exception as exc:
        r['error'] = repr(exc)
        raise
    finally:
        r['status'] = 'terminal'
        report.write_text(json.dumps(r, ensure_ascii=False, indent=2) + '\n', encoding='utf8')
    print(r['groups'], flush=True)
    return 0 if r['accepted'] or r['negativeControlMatched'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
