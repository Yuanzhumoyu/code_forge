"""在显式系统运行库夹具执行 Forge／LLVM 原生 TLS 矩阵，保留高对齐、线程身份和失败证据。"""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import subprocess
import sys

from toolchain import capture, check_identity, compiler_fields, read_identity

ROOT = Path(__file__).resolve().parent.parent
MODELS = ('global-dynamic', 'local-dynamic', 'initial-exec', 'local-exec')


def digest(path):
    with Path(path).open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def program(value):
    found = shutil.which(value)
    if not found:
        raise ValueError(f'找不到工具{value}，请在环境中配置文件路径或PATH')
    return str(Path(found).resolve())


def llvm_tool(name):
    found = shutil.which(name, path=os.environ.get('FORGE_LLVM_BIN') or None)
    if not found:
        raise ValueError(f'找不到LLVM工具{name}，请配置FORGE_LLVM_BIN或PATH')
    return str(Path(found).resolve())


def runtime_link_inputs(configuration):
    """链接输入由运行库声明，不能根据目标名字猜测 libc 文件名或启动对象。"""
    specification = configuration['link']
    if set(specification) != {'shared_libraries', 'startup_objects', 'rustc_arguments'}:
        raise ValueError('运行库必须完整声明共享库、启动对象及编译器链接选项')
    for key, values in specification.items():
        if not isinstance(values, list) or any(not isinstance(value, str) or not value for value in values):
            raise ValueError(f'运行库链接字段{key}必须是非空字符串列表')
    libraries = Path(configuration['libraries']).resolve()

    def library_file(name):
        relative = PurePosixPath(name)
        if relative.is_absolute() or '..' in relative.parts or any(character in name for character in ('\\', ':', '\0')):
            raise ValueError('运行库链接输入必须是库目录内的客体相对路径')
        path = libraries.joinpath(*relative.parts).resolve()
        if not path.is_relative_to(libraries) or not path.is_file():
            raise ValueError(f'运行库链接输入缺失或越界：{name}')
        # 消费到的每个文件都必须有准备器摘要，不能依赖碰巧存在的宿主库。
        if str(path) not in configuration['files']:
            raise ValueError(f'运行库链接输入缺少摘要：{name}')
        return str(path)

    return {
        'shared_libraries': [library_file(name) for name in specification['shared_libraries']],
        'startup_objects': [library_file(name) for name in specification['startup_objects']],
        'rustc_arguments': specification['rustc_arguments'],
    }


def dynamic_call(function, body, object_records, relocations):
    """按实际链接契约检查调用，不由编译器名字决定是否允许描述符。

    变量描述符必须保留该变量身份；模块描述符必须保留偏移零和独立 DTPREL。
    单有 BLR 或其他函数的描述符重定位不足以证明当前 TLS 入口。
    """
    if '__tls_get_addr' in body:
        return True
    if not re.search(r'\b(?:blr|call)\b', body):
        return False
    variable = 'forge_tls_' + function
    named_call = re.search(r'R_\w+_TLSDESC_CALL\s+' + variable + r'\b', object_records)
    named_descriptor = re.search(r'R_\w+_TLSDESC\s+' + variable + r'\b', relocations)
    if named_call and named_descriptor:
        return True
    module_call = re.search(r'R_\w+_TLSDESC_CALL\s+_TLS_MODULE_BASE_\b', object_records)
    module_offset = re.search(r'R_\w+_TLSLD_\w*DTPREL\w*\s+' + variable + r'\b', object_records)
    module_descriptor = re.search(r'R_\w+_TLSDESC\s+-\s+0x0\b', relocations)
    return bool(module_call and module_offset and module_descriptor)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--runtime', type=Path, required=True, help='目标标准库、运行库及完整链接输入配置')
    parser.add_argument('--linux', type=Path, required=True)
    parser.add_argument('--profile', type=int, required=True)
    parser.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
    parser.add_argument('--linker', default='ld.lld')
    parser.add_argument('--linker-flavor', default='gnu-lld')
    parser.add_argument('--linker-argument', action='append', default=[])
    filename = 'forge_rustc.dll' if os.name == 'nt' else ('libforge_rustc.dylib' if sys.platform == 'darwin' else 'libforge_rustc.so')
    parser.add_argument('--backend', type=Path, default=ROOT / 'target/debug' / filename)
    parser.add_argument('--init-sysroot', type=Path, required=True)
    parser.add_argument('--init-target', required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--memory', default='256', help='QEMU客体内存MiB；不改变TLS夹具与全部测试集合')
    parser.add_argument('--timeout', type=int, default=300)
    parser.add_argument('--providers', nargs='+', choices=('forge', 'llvm'), default=['forge', 'llvm'])
    parser.add_argument('--models', nargs='+', choices=MODELS, default=MODELS)
    args = parser.parse_args()
    configuration = json.loads(args.runtime.read_text(encoding='utf-8'))
    link_inputs = runtime_link_inputs(configuration)
    target = configuration['target']
    rustc, linker = program(args.rustc), program(args.linker)
    compiler = capture(rustc, '-vV')
    check_identity(compiler, read_identity())
    if compiler != configuration['compiler']:
        raise ValueError('运行库准备器与实际编译器身份不同')
    installed = Path(capture(rustc, '--print', 'sysroot'))
    # init与待测程序使用独立标准库；测试程序和加载器身份完全来自运行库配置。
    init_sysroot, init_target = args.init_sysroot.resolve(), args.init_target
    init_linker = installed / 'lib/rustlib' / compiler_fields(compiler)['host'] / 'bin' / ('rust-lld' + ('.exe' if os.name == 'nt' else ''))
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    source = ROOT / 'crates/tools/forge-rustc/tests/fixtures/native_tls_data.rs'
    driver = ROOT / 'crates/tools/forge-object/tests/fixtures/native_tls_driver.rs'
    sysroot, native, libraries = (Path(configuration[name]) for name in ('sysroot', 'native', 'libraries'))
    environment = os.environ.copy()
    environment['PATH'] = os.pathsep.join([str(Path(rustc).parent), str(installed / 'lib'),
        str(installed / 'lib/rustlib' / compiler_fields(compiler)['host'] / 'lib'), environment.get('PATH', '')])
    environment.pop('FORGE_ABI_BLESS', None)
    environment.pop('FORGE_UPDATE_GOLDEN', None)
    # 冻结本次编译、对象出口及执行器的全部仓库输入，不继承旧DLL的源码验收。
    objdump, readobj = llvm_tool('llvm-objdump'), llvm_tool('llvm-readobj')
    inputs = [args.runtime.resolve(), args.linux.resolve(), Path(rustc), Path(linker), Path(objdump), Path(readobj), init_linker, args.backend.resolve()]
    for directory in ('crates', 'isa', 'verification', 'src', 'tools', 'examples', 'benches', '.github'):
        for folder, children, names in os.walk(ROOT / directory):
            children[:] = [name for name in children if name not in ('target', '.git')]
            inputs.extend(Path(folder) / name for name in names
                          if Path(name).suffix in ('.rs', '.toml', '.json', '.py', '.ll', '.lalrpop', '.s', '.S', '.txt', '.yml'))
    inputs.extend(ROOT / name for name in ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'rustc-identity.json', '.cargo/config.toml'))
    before = {str(path): digest(path) for path in sorted(set(inputs))}
    # 运行库及标准库每个文件与准备器的终态摘要核对，而非仅核对config.json存在。
    for path, expected in configuration['files'].items():
        if digest(path) != expected:
            raise ValueError(f'运行库输入摘要变化：{path}')
        before[path] = expected
    (output / 'source-before.json').write_text(json.dumps(before, indent=2), encoding='utf-8')
    steps, guests, runtime, artifacts = [], [], dict(configuration['runtime']), []

    def write_result(**fields):
        (output / 'result.json').write_text(json.dumps({'complete': False, 'steps': steps, **fields}, ensure_ascii=False, indent=2), encoding='utf-8')

    def run(label, command, expect_success=True):
        folder = output / label
        folder.mkdir()
        (folder / 'command.json').write_text(json.dumps(dict(command=command, cwd=str(ROOT)), indent=2), encoding='utf-8')
        print('START ' + label, flush=True)
        with (folder / 'stdout').open('xb', buffering=0) as stdout, (folder / 'stderr').open('xb', buffering=0) as stderr:
            result = subprocess.run(command, env=environment, cwd=ROOT, stdout=stdout, stderr=stderr,
                                    creationflags=subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0)
        steps.append(dict(step=label, exit=result.returncode))
        write_result()
        print(f'END {label} {result.returncode}', flush=True)
        if expect_success and result.returncode:
            write_result(complete=True, accepted=False, failedBuildStep=label)
            raise RuntimeError(f'{label}退出{result.returncode}，见独立stderr')
        return folder

    common = ['--edition=2024', '--target=' + target, '--sysroot=' + str(sysroot), '-Cpanic=abort', '-Dwarnings']
    for provider in args.providers:
        for shared in (False, True):
            for model in args.models:
                if shared and model == 'local-exec':
                    continue  # LE按系统ABI只属于主程序；其余三模型保持共享库执行。
                for opt in (0, 2):
                    label = f'{provider}-{model}-o{opt}-' + ('shared' if shared else 'main')
                    obj, executable = output / (label + '.o'), output / label
                    command = [rustc, str(source), '--crate-type=lib', *common, f'-Copt-level={opt}',
                        '-Crelocation-model=' + ('pic' if shared else 'static'), '-Ztls-model=' + model, '--emit=obj=' + str(obj)]
                    if provider == 'forge':
                        command.append('-Zcodegen-backend=' + str(args.backend.resolve()))
                    run(label + '-provider', command)
                    object_listing = run(label + '-object', [readobj, '--sections', '--symbols', '--relocations', str(obj)])
                    artifacts.append(obj)
                    extra = ['-Clink-arg=' + str(obj)]
                    if shared:
                        library = output / ('lib' + label.replace('-', '_') + '.so')
                        run(label + '-library', [linker, *args.linker_argument, '-shared', '-z', 'defs', '-soname', library.name,
                            str(obj), *link_inputs['shared_libraries'], str(native / configuration['profile']['loader']),
                            '-o', str(library)])
                        library_listing = run(label + '-program-headers', [readobj, '--program-headers', '--relocations', str(library)])
                        listing = run(label + '-disassemble', [objdump, '-d', '--no-show-raw-insn', str(library)])
                        if model in ('global-dynamic', 'local-dynamic'):
                            assembly = (listing / 'stdout').read_text()
                            relocations = (library_listing / 'stdout').read_text()
                            object_records = (object_listing / 'stdout').read_text()
                            for function in ('initialized', 'zero', 'pointer', 'zst'):
                                match = re.search(r'<forge_native_tls_' + function + r'>:\n(.*?)(?=\n[0-9a-f]+ <|\Z)', assembly, re.S)
                                if not match or not dynamic_call(function, match[1], object_records, relocations):
                                    raise ValueError(f'{label}/{function}缺少实际动态解析器调用')
                        runtime['lib/' + library.name] = str(library)
                        extra = ['-Lnative=' + str(output), '-ldylib=' + library.name.removeprefix('lib').removesuffix('.so')]
                        artifacts.append(library)
                    run(label + '-consumer', [rustc, str(driver), '--test', *common, '--cfg=forge_native_tls_addresses',
                        '-Zpanic-abort-tests', '-Copt-level=2', '-Cstrip=symbols', '-Crelocation-model=pic',
                        *link_inputs['rustc_arguments'],
                        '-Clinker=' + linker, '-Zunstable-options', '-Clinker-flavor=' + args.linker_flavor, '-Lnative=' + str(libraries),
                        *['-Clink-arg=' + value for value in args.linker_argument],
                        '-Clink-arg=--sysroot=' + str(native), '-Clink-arg=--dynamic-linker=/' + configuration['profile']['loader'],
                        *['-Clink-arg=' + path for path in link_inputs['startup_objects']], *extra,
                        '-Clink-arg=' + str(native / configuration['profile']['loader']), '-o', str(executable)])
                    guests.append((label, executable))
                    artifacts.append(executable)
    command = [sys.executable, str(ROOT / 'verification/linux_tests.py'), '--config', str(args.linux.resolve()),
        '--profile', str(args.profile), '--target', init_target, '--sysroot', str(init_sysroot), '--rustc', rustc,
        '--linker', str(init_linker), '--memory', args.memory, '--timeout', str(args.timeout), '--output', str(output / 'linux')]
    for name, path in runtime.items():
        command.extend(['--runtime', name + '=' + path])
    for name, path in guests:
        command.extend(['--test', name + '=' + str(path)])
    run('execute', command, expect_success=False)
    report_path = output / 'linux/result.json'
    execution = json.loads(report_path.read_text()) if report_path.exists() else None
    changed = [path for path, sha in before.items() if digest(path) != sha]
    (output / 'source-after.json').write_text(json.dumps({path: digest(path) for path in before}, indent=2), encoding='utf-8')
    accepted = (not changed and execution is not None and execution['accepted']
                and len(execution['suites']) == len(guests)
                and all(suite['passed'] == 3 and suite['ignored'] == 0 and suite['filtered_out'] == 0
                        for suite in execution['suites']))
    write_result(complete=True, accepted=accepted, sourceDrift=changed, actualLinuxExecution=execution and execution['actualLinuxExecution'],
                 tests=execution and execution['tests'], suites=len(guests), target=target, providers=args.providers,
                 models=args.models, optimizationLevels=[0, 2], requiredAlignment=65536,
                 backendSHA256=digest(args.backend), executionReport=str(report_path), completeGoalAccepted=False,
                 runtimeConfiguration=str(args.runtime.resolve()), runtimeConfigurationSHA256=digest(args.runtime),
                 artifacts=[dict(path=str(path), bytes=path.stat().st_size, sha256=digest(path)) for path in artifacts])
    raise SystemExit(0 if accepted else 1)


if __name__ == '__main__':
    main()
