"""固定工具链下编译完整生态示例，对照Forge与LLVM的实际输出，缓存由Cargo统一管理。"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time
import tomllib

import artifact_metrics
from stdlib_artifacts import cargo_delivery, locked_target_rlibs
from toolchain import capture, read_configuration, verify

ROOT = Path(__file__).resolve().parent.parent


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def matches_cfg(expression, cfg):
    """沿用仓库的Cargo cfg条件选择链接参数，不另建宿主／架构名单。"""
    expression = expression.strip()
    if '(' not in expression:
        return re.sub(r'\s*=\s*', '=', expression) in cfg
    match = re.fullmatch(r'(all|any|not)\((.*)\)', expression)
    if not match:
        raise ValueError(f'不支持的Cargo cfg条件：{expression}')
    parts, depth, start = [], 0, 0
    for index, char in enumerate(match[2]):
        depth += (char == '(') - (char == ')')
        if char == ',' and depth == 0:
            parts.append(match[2][start:index])
            start = index + 1
    if match[2][start:].strip():
        parts.append(match[2][start:])
    values = [matches_cfg(part, cfg) for part in parts]
    if match[1] == 'not':
        if len(values) != 1:
            raise ValueError('cfg not需要唯一条件')
        return not values[0]
    return all(values) if match[1] == 'all' else any(values)


def flags_for(configuration, target, cfg):
    def array(value):
        # Cargo同时接受数组和按空白分隔的字符串；不使用shell解释参数。
        return value.split() if isinstance(value, str) else value.copy()

    targets = configuration.get('target', {})
    # Cargo合并精确目标与全部匹配cfg项，不能把linker的优先级规则套到rustflags上。
    # https://doc.rust-lang.org/cargo/reference/config.html#buildrustflags
    flags = array(targets.get(target, {}).get('rustflags', []))
    for key, value in sorted(targets.items()):
        if key.startswith('cfg(') and key.endswith(')') and matches_cfg(key[4:-1], cfg):
            flags.extend(array(value.get('rustflags', [])))
    return flags or array(configuration.get('build', {}).get('rustflags', []))


def _walk_inventory():
    """`rg` 不可用时的等价清单：同样的排除项，按路径排序保证确定性。"""
    excluded = {'.git', 'target', '__pycache__', '.npm-cache'}
    names = []
    for root, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(d for d in dirs if d not in excluded)
        base = Path(root).relative_to(ROOT)
        for name in sorted(files):
            rel = (base / name).as_posix()
            if any(part in excluded for part in rel.split('/')):
                continue
            names.append(rel)
    return names


def inventory():
    try:
        names = capture('rg', '--files', '--hidden', '-g', '!target/**', '-g', '!.git/**',
                        '-g', '!**/target/**', '-g', '!**/__pycache__/**', '-g', '!.npm-cache/**').splitlines()
    except FileNotFoundError:
        # 离线/精简环境没有 ripgrep：退回 Python 遍历（清单语义相同）。
        names = _walk_inventory()
    return {Path(name).as_posix(): digest(ROOT / name) for name in names}


def build_environment(parent, frontend_threads):
    """Cargo 的作业许可由调用者控制；单次 rustc/Forge 的线程上界不应扩大包级并发。"""
    env = parent.copy()
    env.setdefault('CARGO_BUILD_JOBS', str(frontend_threads))
    env['FORGE_CODEGEN_THREADS'] = str(frontend_threads)
    return env


def read_program_contract(manifest):
    """夹具声明两个流的完整 UTF-8 字节；从配置加载，不根据程序名、宿主或目标分派。"""
    data = tomllib.loads(manifest.read_text(encoding='utf-8'))
    contract = data
    for key in ('package', 'metadata', 'forge-verification'):
        contract = contract.get(key) if isinstance(contract, dict) else None
    if not isinstance(contract, dict) or set(contract) != {'stdout', 'stderr'}:
        raise ValueError('生态夹具须在 package.metadata.forge-verification 明确声明 stdout 和 stderr')
    if any(not isinstance(value, str) for value in contract.values()):
        raise ValueError('生态夹具的两个预期流必须是 TOML 字符串')
    return {key: contract[key].encode('utf-8') for key in ('stdout', 'stderr')}


def check_program_output(expected, stdout, stderr):
    """两个后端即使同样截断也不能通过；换行、重复行、尾部字节和 stderr 都是行为。"""
    observed = {'stdout': stdout, 'stderr': stderr}
    for channel, data in observed.items():
        wanted = expected[channel]
        if data != wanted:
            offset = next((index for index, (a, b) in enumerate(zip(data, wanted)) if a != b),
                          min(len(data), len(wanted)))
            raise ValueError(f'生态程序 {channel} 在字节 {offset} 不同：预期 {len(wanted)} 字节，实际 {len(data)} 字节')
    return {name: {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
            for name, data in observed.items()}


def summarize_events(path):
    """聚合 Forge codegen 事件（COMPILE-DONE / ALLOC-SUMMARY / EMIT-SUMMARY）。

    事件是机读出口；这里只求和/取峰值，不解析人读文本。缺失文件返回 None。
    """
    path = Path(path)
    if not path.is_file():
        return None
    compile_events, alloc_events, emit_events = [], [], []
    for line in path.read_text(encoding='utf-8').splitlines():
        if not line.startswith('{'):
            continue
        event = json.loads(line)
        name = event.get('event')
        if name == 'COMPILE-DONE':
            compile_events.append(event)
        elif name == 'ALLOC-SUMMARY':
            alloc_events.append(event)
        elif name == 'EMIT-SUMMARY':
            emit_events.append(event)
    stages = ['blocks_us', 'vreg_us', 'lower_us', 'peep_us', 'regalloc_us', 'frame_us', 'emit_us']
    return {
        'functions': len(compile_events),
        'total_us': sum(event.get('total_us', 0) for event in compile_events),
        'stage_us': {key: sum(event.get(key, 0) for event in compile_events) for key in stages},
        'code_bytes': sum(event.get('code_bytes', 0) for event in compile_events),
        'spills': sum(event.get('spills', 0) for event in alloc_events),
        'edits': sum(event.get('edits', 0) for event in alloc_events),
        'peak_live': max((event.get('peak_live', 0) for event in alloc_events), default=0),
        'relocs': sum(event.get('relocs', 0) for event in emit_events),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--manifest', type=Path, default=ROOT / 'examples/forge-rustc-std-hello/Cargo.toml')
    parser.add_argument('--target', help='默认使用已核对rustc的真实宿主；跨目标必须配置执行器')
    parser.add_argument('--backend', type=Path, help='默认读取根target/debug中的本宿主动态库')
    parser.add_argument('--sysroot', type=Path, help='目标标准库目录；宿主过程宏仍使用固定宿主工具链')
    parser.add_argument('--linker', help='目标链接器路径或PATH名称，Forge与LLVM使用同一链接器')
    parser.add_argument('--link-arg', action='append', default=[], help='目标链接器参数，可重复；以--link-arg=VALUE传递')
    parser.add_argument('--levels', nargs='+', choices=['0', '1', '2', '3', 's', 'z'], default=['0', '2'])
    parser.add_argument('--overflow-checks', choices=['on', 'off'], default='on')
    parser.add_argument('--frontend-threads', type=int, default=1,
                        help='目标rustc查询池和Forge函数编译的有界并发数，默认1')
    parser.add_argument('--build-timeout', type=int, default=7200,
                        help='每份完整生态构建的超时秒数，默认7200')
    parser.add_argument('--output', type=Path, default=ROOT / 'target/stdlib-programs')
    parser.add_argument('--fresh-target', action='store_true',
                        help='每次构建使用全新 target/build 目录（冷构建，公平对比）')
    parser.add_argument('--events', action='store_true',
                        help='额外写 FORGE_CODEGEN_EVENTS（会显著拖慢构建；默认关闭，只用于画像）')
    parser.add_argument('--metrics', action='store_true',
                        help='额外记录产物大小/.text/指令数/分支数与 Forge codegen 事件')
    parser.add_argument('--runner', nargs=argparse.REMAINDER,
                        help='跨目标执行命令，必须含{executable}；置于所有其他参数后')
    arguments = parser.parse_args()
    if arguments.frontend_threads < 1 or arguments.build_timeout < 1:
        parser.error('线程数与构建超时必须为正数')
    if len(set(arguments.levels)) != len(arguments.levels):
        parser.error('优化档位不能重复')
    if arguments.runner is not None and (not arguments.runner or
                                         not any('{executable}' in arg for arg in arguments.runner)):
        parser.error('执行器命令必须明确引用{executable}')
    output = arguments.output.resolve() / f'run-{time.time_ns()}'
    output.mkdir(parents=True, exist_ok=False)
    print(output, flush=True)
    rows = []

    def write(name, value):
        (output / name).write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')

    env = build_environment(os.environ, arguments.frontend_threads)
    temporary = output / 'tmp'
    temporary.mkdir()
    env.update(TEMP=str(temporary), TMP=str(temporary), CARGO_NET_OFFLINE='true',
               CARGO_INCREMENTAL='0', CARGO_TERM_COLOR='never', PYTHONDONTWRITEBYTECODE='1')
    env.setdefault('CARGO_HOME', str(ROOT / 'target/cargo-home'))
    # 本次后端、参数与编译器均由显式配置拥有，禁止残留覆盖或bless变量改变验证语义。
    for name in ['RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_BUILD_RUSTFLAGS', 'RUSTC', 'CARGO_BUILD_RUSTC',
                 'RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER',
                 'CARGO_BUILD_RUSTC_WRAPPER', 'FORGE_ABI_BLESS', 'FORGE_UPDATE_GOLDEN', 'FORGE_PIN_WRITE',
                 'FORGE_BENCH']:
        env.pop(name, None)
    for name in list(env):
        if name.startswith('CARGO_TARGET_') and name.endswith('_RUSTFLAGS'):
            env.pop(name)

    def run(name, command, timeout):
        write(name + '-command.json', dict(command=command, environment={key: env[key] for key in
              ['CARGO_HOME', 'CARGO_NET_OFFLINE', 'CARGO_BUILD_JOBS', 'FORGE_CODEGEN_THREADS',
               'CARGO_PROFILE_DEV_OPT_LEVEL', 'FORGE_CODEGEN_EVENTS', 'TEMP', 'TMP'] if key in env}))
        print('START ' + name, flush=True)
        started = time.monotonic()
        try:
            # 直接写文件，长构建期间仍可检查进度，并保留超时前的原始输出。
            with (output / (name + '-stdout.log')).open('xb') as stdout_file, \
                 (output / (name + '-stderr.log')).open('xb') as stderr_file:
                process = subprocess.run(command, cwd=ROOT, env=env, stdout=stdout_file,
                                         stderr=stderr_file, timeout=timeout)
            code, timed_out = process.returncode, False
        except subprocess.TimeoutExpired:
            code, timed_out = None, True
        stdout = (output / (name + '-stdout.log')).read_bytes()
        stderr = (output / (name + '-stderr.log')).read_bytes()
        row = dict(step=name, exit=code, timeout=timed_out, seconds=time.monotonic() - started)
        rows.append(row)
        write('result.json', dict(status='running', accepted=False, steps=rows, fullAuditAccepted=False))
        print(json.dumps(row), flush=True)
        if code != 0 or timed_out:
            raise RuntimeError(f'{name}失败；见{output / (name + "-stderr.log")}\n'
                               + stderr.decode('utf-8', errors='replace')[-4000:])
        return stdout

    before = inventory()
    write('source-before.json', before)
    try:
        identity = verify(read_configuration())
        write('identity.json', identity)
        host = identity['compiler']['host']
        target = arguments.target or host
        if arguments.runner is None and target != host:
            raise ValueError('跨目标不能在宿主直接执行；用--runner声明真实执行器')
        backend = arguments.backend or ROOT / 'target/debug' / (
            'forge_rustc.dll' if os.name == 'nt' else
            'libforge_rustc.dylib' if sys.platform == 'darwin' else 'libforge_rustc.so')
        backend = backend.resolve()
        if not backend.is_file() or not backend.stat().st_size:
            raise ValueError('先构建当前forge-rustc后端或显式指定--backend')
        backend_sha = digest(backend)
        # Cargo把rustflags中的路径纳入缓存键，却不会跟踪同路径DLL的内容变化。
        # 不可变的构建产物路径使新后端必然重编目标依赖；宿主LLVM工具缓存仍共享。
        cached_backend = ROOT / 'target/stdlib-programs/backends' / backend_sha / backend.name
        cached_backend.parent.mkdir(parents=True, exist_ok=True)
        if not cached_backend.exists():
            shutil.copy2(backend, cached_backend)
        if digest(cached_backend) != backend_sha:
            raise ValueError('按内容寻址的后端缓存与生产DLL摘要不同')
        configuration = tomllib.loads((ROOT / '.cargo/config.toml').read_text(encoding='utf-8'))
        host_cfg = set(capture('rustc', '--print', 'cfg').splitlines())
        target_cfg = set(capture('rustc', '--print', 'cfg', '--target', target).splitlines())
        host_flags = flags_for(configuration, host, host_cfg)
        target_flags = flags_for(configuration, target, target_cfg)
        # 编译环境只追加到目标侧；Cargo的宿主配置继续拥有过程宏和构建脚本。
        # sysroot、链接器及参数是显式输入，不根据目标名称猜测系统安装路径。
        compilation_flags = []
        if arguments.sysroot is not None:
            compilation_flags.append('--sysroot=' + str(arguments.sysroot.resolve()))
        if arguments.linker is not None:
            compilation_flags.append('-Clinker=' + arguments.linker)
        compilation_flags.extend('-Clink-arg=' + value for value in arguments.link_arg)
        cargo = ['cargo', '+' + identity['configuration']['channel'], '-Zhost-config', '-Ztarget-applies-to-host']
        manifest = arguments.manifest.resolve()
        if not manifest.is_file() or not manifest.with_name('Cargo.lock').is_file():
            raise ValueError('生态夹具必须已有manifest和锁文件；验证不生成依赖版本')
        contract = read_program_contract(manifest)
        lockfile = manifest.with_name('Cargo.lock')
        required_rlibs = locked_target_rlibs(manifest, lockfile)
        lock_sha = digest(lockfile)
        manifest_sha = digest(manifest)
        configuration_path = output / 'cargo-host.toml'
        configuration_path.write_text('target-applies-to-host = false\n[host]\nrustflags = '
                                      + json.dumps(host_flags) + '\n', encoding='utf-8')
        write('inputs.json', dict(target=target, host=host, manifest=str(manifest), manifestSHA256=manifest_sha,
                                 lockSHA256=lock_sha, requiredTargetRlibs=sorted(required_rlibs),
                                 backend=str(backend), backendSHA256=backend_sha,
                                 cachedBackend=str(cached_backend),
                                 frontendThreads=arguments.frontend_threads, cargoBuildJobs=env['CARGO_BUILD_JOBS'],
                                 hostFlags=host_flags, targetFlags=target_flags,
                                 targetCompilationFlags=compilation_flags,
                                 standardLibraryCompiledByLLVM=True, buildToolsCompiledByLLVM=True))
        if arguments.fresh_target:
            tag = str(time.time_ns())
            target_dir = output / ('target-' + tag)
            build_dir = output / ('build-' + tag)
        else:
            target_dir = ROOT / 'target/stdlib-programs/cache'
            build_dir = ROOT / 'target/build/stdlib-programs'
        executable_pairs = []
        for level in arguments.levels:
            env['CARGO_PROFILE_DEV_OPT_LEVEL'] = level
            outputs = []
            for implementation in ['forge', 'llvm']:
                # Cargo自行合并仓库triple/cfg数组；这里只追加本轮验证参数，避免重复配置项。
                label = implementation + '-o' + level
                event_path = output / (label + '-events.jsonl')
                if implementation == 'forge' and arguments.events:
                    env['FORGE_CODEGEN_EVENTS'] = str(event_path)
                else:
                    env.pop('FORGE_CODEGEN_EVENTS', None)
                flags = [*compilation_flags, '-Cpanic=abort', '-Coverflow-checks=' + arguments.overflow_checks]
                if arguments.frontend_threads > 1:
                    flags.append('-Zthreads=' + str(arguments.frontend_threads))
                if implementation == 'forge':
                    flags.append('-Zcodegen-backend=' + str(cached_backend))
                # 所有重复--config位于build后，防止Cargo跨子命令参数覆盖。
                command = [*cargo, 'build', '--manifest-path', str(manifest), '--offline', '--locked',
                           '--target', target, '--target-dir', str(target_dir),
                           '--config', str(configuration_path), '--config',
                           'build.build-dir=' + json.dumps(str(build_dir)),
                           '--config', 'target.' + target + '.rustflags=' + json.dumps(flags),
                           '--message-format=json-render-diagnostics']
                stdout = run(label + '-build', command, arguments.build_timeout)
                build_seconds = rows[-1]['seconds']
                artifact, units = cargo_delivery(stdout, manifest, target, level, (target_dir, build_dir),
                                                 required_rlibs=required_rlibs)
                original = Path(artifact['executable'])
                directory = output / label
                directory.mkdir()
                executable = directory / original.name
                shutil.copy2(original, executable)
                command = [str(executable)] if arguments.runner is None else [
                    arg.replace('{executable}', str(executable)) for arg in arguments.runner]
                stdout = run(label + '-execute', command, 120)
                stderr = (output / (label + '-execute-stderr.log')).read_bytes()
                streams = check_program_output(contract, stdout, stderr)
                outputs.append((stdout, stderr))
                metrics = {'buildSeconds': build_seconds}
                if arguments.metrics:
                    try:
                        metrics.update(artifact_metrics.measure(executable))
                    except (OSError, RuntimeError, ValueError) as error:
                        metrics['error'] = f'产物度量失败：{error}'
                    metrics['events'] = (summarize_events(event_path)
                                         if implementation == 'forge' else None)
                executable_pairs.append(dict(implementation=implementation, level=level,
                                             case=manifest.parent.name, path=str(executable),
                                             sha256=digest(executable), cargoArtifact=artifact, targetUnits=units,
                                             streams=streams, metrics=metrics))
            # 次序、重复行和退出码均属契约；不能用无序集合比较抹掉差异。
            if outputs[0] != outputs[1]:
                raise ValueError(f'O{level}的Forge/LLVM完整输出不同')
        after = inventory()
        drift = [name for name in before.keys() | after.keys() if before.get(name) != after.get(name)]
        write('source-after.json', after)
        if drift or digest(backend) != backend_sha or digest(manifest) != manifest_sha or digest(lockfile) != lock_sha:
            raise ValueError(f'验证期间源码变化：{drift}')
        write('result.json', dict(status='terminal', accepted=True, steps=rows, executables=executable_pairs,
                                 sourceDrift=[], target=target, levels=arguments.levels,
                                 fullAuditAccepted=False, captured=datetime.now(timezone.utc).isoformat()))
        print('all_levels_ok=true', flush=True)
        return 0
    except (ValueError, RuntimeError, OSError, KeyError) as error:
        write('result.json', dict(status='terminal', accepted=False, steps=rows, error=str(error),
                                 fullAuditAccepted=False))
        print(str(error), file=sys.stderr, flush=True)
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
