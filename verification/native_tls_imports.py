"""配置驱动的原生 TLS 声明验收；本机与跨宿主共用独立 LLVM 夹具和完整执行矩阵。"""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import tomllib

from linux_tests import inspect_events
from native_tls import digest, program
from toolchain import capture, check_identity, compiler_fields, read_identity

ROOT = Path(__file__).resolve().parent.parent
CASES = [(opt, units) for opt in (0, 2) for units in (1, 4)]


def expand(value):
    """环境覆盖必须可解析，不能把拼错的变量当成路径继续搜索另一套工具。"""
    if not isinstance(value, str) or not value.strip():
        raise ValueError('配置字符串必须非空')

    def replace(match):
        name = match[1]
        if not os.environ.get(name):
            raise ValueError(f'缺少配置使用的环境变量：{name}')
        return os.environ[name]

    return re.sub(r'\$\{([A-Za-z_][A-Za-z_0-9]*)\}', replace, value)


def local_path(value, base):
    path = Path(expand(value))
    return (base / path).resolve() if not path.is_absolute() else path.resolve()


def fields(table, required, optional=()):
    if not isinstance(table, dict) or not set(required) <= table.keys() or table.keys() - set(required) - set(optional):
        raise ValueError(f'配置字段错误：需要{required}，允许{optional}，实际{table}')


def read_targets(path, host):
    if path is None:
        if sys.platform != 'linux':
            raise ValueError('非 Linux 宿主需要 FORGE_NATIVE_TLS_IMPORTS_CONFIG；参见 verification/native-tls-imports.toml')
        return [{'target': host, 'rustc_arguments': [], 'execution': {'kind': 'native'}}], ROOT
    path = path.resolve()
    configuration = tomllib.loads(path.read_text(encoding='utf-8'))
    fields(configuration, ('version', 'targets'))
    if type(configuration['version']) is not int or configuration['version'] != 1:
        raise ValueError('原生 TLS 配置版本必须为1')
    targets = configuration['targets']
    if not isinstance(targets, list) or not targets:
        raise ValueError('原生 TLS 目标清单不能为空')
    names = set()
    for target in targets:
        fields(target, ('target', 'execution'), ('sysroot', 'linker', 'rustc_arguments'))
        name = target['target']
        if not isinstance(name, str) or not re.fullmatch(r'[a-zA-Z0-9_.-]+', name) or name in names:
            raise ValueError('目标名必须非空、唯一且可用作证据目录名')
        names.add(name)
        arguments = target.setdefault('rustc_arguments', [])
        if not isinstance(arguments, list) or any(not isinstance(arg, str) or not arg for arg in arguments):
            raise ValueError('rustc_arguments必须为字符串列表')
        # 选项仅配置目标链接契约；输入、后端及测试集合由正式入口拥有。
        if any(not arg.startswith('-C') or arg.startswith(('-Ccodegen-units', '-Copt-level')) for arg in arguments):
            raise ValueError('rustc_arguments仅允许非矩阵选项的-C参数')
        execution = target['execution']
        if not isinstance(execution, dict):
            raise ValueError('execution必须是配置表')
        if execution.get('kind') == 'native':
            fields(execution, ('kind',))
            if sys.platform != 'linux' or name != host:
                raise ValueError('native执行必须匹配实际Linux宿主；跨目标使用linux执行器')
        elif execution.get('kind') == 'linux':
            fields(execution, ('kind', 'config', 'profile'), ('memory', 'timeout', 'init'))
            if type(execution['profile']) is not int or execution['profile'] < 0:
                raise ValueError('Linux profile必须是非负整数')
            for key in ('memory', 'timeout'):
                if key in execution and (type(execution[key]) not in (str, int) or
                                         not str(execution[key]).isdigit() or int(execution[key]) <= 0):
                    raise ValueError(f'Linux {key}必须是正整数')
            if 'init' in execution:
                fields(execution['init'], (), ('target', 'sysroot', 'linker'))
        else:
            raise ValueError('execution.kind必须是native或linux')
    return targets, path.parent


def resolve_linker(value, base):
    value = expand(value)
    return program(str(local_path(value, base)) if '/' in value or '\\' in value else value)


def checked(command, directory, name, environment, timeout=600):
    """命令、输出和真实终态留在原目录；任何失败或超时均拒绝验收。"""
    (directory / f'{name}-command.json').write_text(json.dumps(command, indent=2), encoding='utf-8')
    print(f'START {directory.name}/{name}', flush=True)
    started = time.monotonic()
    timed_out = False
    with (directory / f'{name}-stdout.log').open('xb', buffering=0) as stdout, \
            (directory / f'{name}-stderr.log').open('xb', buffering=0) as stderr:
        with subprocess.Popen(command, cwd=ROOT, env=environment, stdout=stdout, stderr=stderr) as process:
            try:
                code = process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                timed_out = True
                process.kill()
                code = process.wait()
    status = {'exit': code, 'timeout': timed_out, 'seconds': time.monotonic() - started}
    (directory / f'{name}-status.json').write_text(json.dumps(status), encoding='utf-8')
    if code or timed_out:
        raise RuntimeError(f'{directory / name}：{status}；查看原stdout/stderr日志')
    print(f'END {directory.name}/{name}: {code}', flush=True)
    return (directory / f'{name}-stdout.log').read_text(encoding='utf-8', errors='replace')


def execute(target, base, directory, binaries, rustc, sysroot, lld, environment):
    execution = target['execution']
    if execution['kind'] == 'native':
        suites = []
        for name, binary in binaries:
            text = checked([str(binary), '--test-threads=1', '-Zunstable-options', '--format=json'],
                           directory, f'{name}-execute', environment)
            report = inspect_events(text, 1)
            if not report['accepted'] or sum(suite['passed'] for suite in report['suites']) != 1:
                raise ValueError(f'本机TLS测试未完整执行：{report}')
            suites.extend(report['suites'])
        return {'accepted': True, 'actualLinuxExecution': True, 'suites': suites, 'tests': len(suites)}
    init = execution.get('init', {})
    init_target = init.get('target', target['target'])
    init_sysroot = local_path(init['sysroot'], base) if 'sysroot' in init else sysroot
    init_linker = resolve_linker(init['linker'], base) if 'linker' in init else lld
    command = [sys.executable, '-B', str(ROOT / 'verification/linux_tests.py'),
               '--config', str(local_path(execution['config'], base)), '--profile', str(execution['profile']),
               '--target', init_target, '--rustc', rustc, '--sysroot', str(init_sysroot), '--linker', init_linker,
               '--memory', str(execution.get('memory', '512')), '--timeout', str(execution.get('timeout', 180)),
               '--output', str(directory / 'linux')]
    for name, binary in binaries:
        command += ['--test', f'{name}={binary}']
    checked(command, directory, 'execute-linux', environment,
            timeout=int(execution.get('timeout', 180)) + 600)
    report = json.loads((directory / 'linux/result.json').read_text(encoding='utf-8'))
    if not (report['accepted'] and report['actualLinuxExecution'] and
            report['process'] == {'exit': 0, 'timeout': False} and
            [suite['passed'] for suite in report['suites']] == [1] * len(CASES) and
            report['test_exits'] == [[name, '0'] for name, _ in binaries]):
        raise ValueError('Linux执行器未完成全部TLS测试或缺少真实内核证据')
    return report


def verify(args, output):
    rustc = program(args.rustc)
    verbose = capture(rustc, '-vV')
    host = check_identity(verbose, read_identity())
    installed = Path(capture(rustc, '--print', 'sysroot')).resolve()
    lld = program(str(installed / 'lib/rustlib' / host / 'bin' / 'rust-lld'))
    targets, base = read_targets(args.config, host)
    environment = os.environ.copy()
    environment['PATH'] = os.pathsep.join([str(installed / 'bin'), str(installed / 'lib'),
        str(installed / 'lib/rustlib' / host / 'lib'), environment.get('PATH', '')])
    fixtures = ROOT / 'crates/tools/forge-rustc/tests/fixtures'
    inputs = {Path(__file__).resolve(), Path(rustc), Path(lld), args.backend.resolve(), ROOT / 'rustc-identity.json',
              ROOT / 'crates/tools/forge-rustc/tests/native_tls_imports.rs'}
    inputs.update(fixtures / f'native_tls_imports_{name}.rs' for name in ('provider', 'consumer', 'driver'))
    inputs.update(ROOT / 'verification' / name for name in
                  ('linux_tests.py', 'linux_image.py', 'elf.py', 'native_tls.py', 'toolchain.py',
                   'fixtures/linux_test_init.rs', 'fixtures/linux_test_limits.rs'))
    if args.config:
        inputs.add(args.config.resolve())
    prepared = []
    for target in targets:
        name = target['target']
        if 'target_os="linux"' not in capture(rustc, '--print', 'cfg', '--target', name).splitlines():
            raise ValueError(f'原生系统TLS声明验收要求Linux目标：{name}')
        sysroot = local_path(target['sysroot'], base) if 'sysroot' in target else installed
        libraries = sysroot / 'lib/rustlib' / name / 'lib'
        if not libraries.is_dir():
            raise ValueError(f'缺少目标标准库：{libraries}；使用固定渠道rustup target add或配置sysroot')
        inputs.update(path.resolve() for path in libraries.rglob('*') if path.is_file())
        linker = resolve_linker(target['linker'], base) if 'linker' in target else lld
        if target['execution']['kind'] == 'native' and 'linker' not in target:
            linker = None  # 本机使用rustc目标默认的系统驱动，保留平台默认链接契约。
        elif linker:
            inputs.add(Path(linker))
        if target['execution']['kind'] == 'linux':
            config = local_path(target['execution']['config'], base)
            inputs.update((config, config.parent / 'kernels.json'))
            execution = target['execution']
            profiles = tomllib.loads(config.read_text(encoding='utf-8'))['targets']
            if execution['profile'] >= len(profiles):
                raise ValueError('Linux profile超出内核配置清单')
            profile = profiles[execution['profile']]
            inputs.add(Path(program(profile['runner'])))
            runner_arguments = profile['runner_args']
            inputs.add(Path(runner_arguments[runner_arguments.index('-kernel') + 1]).resolve())
            init = execution.get('init', {})
            if 'linker' in init:
                inputs.add(Path(resolve_linker(init['linker'], base)))
            if 'sysroot' in init:
                init_libraries = local_path(init['sysroot'], base) / 'lib/rustlib' / init.get('target', name) / 'lib'
                if not init_libraries.is_dir():
                    raise ValueError(f'缺少初始化程序标准库：{init_libraries}')
                inputs.update(path.resolve() for path in init_libraries.rglob('*') if path.is_file())
        prepared.append((target, sysroot, linker))
    baseline = {str(path): digest(path) for path in sorted(inputs)}
    (output / 'inputs.json').write_text(json.dumps(baseline, indent=2), encoding='utf-8')
    (output / 'compiler.json').write_text(json.dumps(compiler_fields(verbose), indent=2), encoding='utf-8')
    reports = []
    try:
        for target, sysroot, linker in prepared:
            directory = output / target['target']
            directory.mkdir()
            common = ['--edition=2024', '--target=' + target['target'], '--sysroot=' + str(sysroot),
                      '-Cpanic=abort', '-Crelocation-model=static', '-Zunstable-options', '-Dwarnings']
            # 目标及链接选项由配置声明，不根据ISA名字选择GNU、LLD或运行库布局。
            common += [expand(argument) for argument in target['rustc_arguments']]
            if linker:
                common.append('-Clinker=' + linker)
            binaries = []
            for opt, units in CASES:
                name = f'o{opt}-cgu{units}'
                case = directory / name
                case.mkdir()
                objects = []
                for implementation, source in [('llvm', 'provider'), ('forge', 'consumer')]:
                    obj = case / f'{source}.o'
                    command = [rustc, str(fixtures / f'native_tls_imports_{source}.rs'), *common,
                               '--crate-type=lib', f'-Copt-level={opt}', f'-Ccodegen-units={units}', '--emit=obj=' + str(obj)]
                    if implementation == 'forge':
                        command.append('-Zcodegen-backend=' + str(args.backend.resolve()))
                    checked(command, case, implementation, environment)
                    objects.append(obj)
                binary = case / 'driver'
                checked([rustc, str(fixtures / 'native_tls_imports_driver.rs'), *common, '--test',
                         '-Zpanic-abort-tests', *['-Clink-arg=' + str(obj) for obj in objects], '-o', str(binary)],
                        case, 'driver', environment)
                binaries.append((name, binary))
            report = execute(target, base, directory, binaries, rustc, sysroot, lld, environment)
            reports.append({'target': target['target'], 'tests': report['tests'], 'execution': target['execution']['kind'],
                            'accepted': report['accepted'], 'actualLinuxExecution': report['actualLinuxExecution']})
            (output / 'targets.json').write_text(json.dumps(reports, indent=2), encoding='utf-8')
    finally:
        drift = [path for path, expected in baseline.items() if not Path(path).is_file() or digest(path) != expected]
        (output / 'input-drift.json').write_text(json.dumps(drift, indent=2), encoding='utf-8')
    if drift:
        raise ValueError(f'执行期间输入发生变化：{drift}')
    return {'accepted': True, 'targets': reports, 'tests': sum(report['tests'] for report in reports),
            'inputDrift': drift, 'backendSHA256': baseline[str(args.backend.resolve())]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', type=Path, default=os.environ.get('FORGE_NATIVE_TLS_IMPORTS_CONFIG'))
    parser.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
    filename = 'forge_rustc.dll' if os.name == 'nt' else 'libforge_rustc.so'
    if sys.platform == 'darwin':
        filename = 'libforge_rustc.dylib'
    parser.add_argument('--backend', type=Path, default=os.environ.get('FORGE_RUSTC_BACKEND', ROOT / 'target/debug' / filename))
    parser.add_argument('--output', type=Path, default=os.environ.get('FORGE_NATIVE_TLS_IMPORTS_OUTPUT'))
    args = parser.parse_args()
    output = (args.output or ROOT / 'target/native-tls-imports' / f'{os.getpid()}-{time.time_ns()}').resolve()
    output.mkdir(parents=True, exist_ok=False)
    try:
        result = verify(args, output)
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        result = {'accepted': False, 'error': str(error)}
    result.update(captured=datetime.now(timezone.utc).isoformat(), status='terminal')
    (output / 'result.json').write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding='utf-8')
    print(json.dumps({'report': str(output / 'result.json'), **result}, ensure_ascii=False), flush=True)
    if not result['accepted']:
        raise SystemExit(1)
    # 每个案例只有在全部配置目标都真实执行后才发布；门禁拒绝缺失的执行矩阵。
    print('FORGE-TEST-EVENT ' + json.dumps({'version': 1, 'matrix': 'native_tls_imports',
        'cases': [{'name': f'o{opt}-cgu{units}', 'outcome': {'status': 'executed'}} for opt, units in CASES]}), flush=True)


if __name__ == '__main__':
    main()
