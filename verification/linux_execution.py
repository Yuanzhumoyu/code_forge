"""Linux程序与libtest共享映像启动、内核身份及进程回收证据。"""
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parent.parent


def digest(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def checked(command, directory, name, timeout=600):
    (directory / f'{name}-command.json').write_text(json.dumps(command, ensure_ascii=False), encoding='utf-8')
    stdout, stderr = directory / f'{name}-stdout.log', directory / f'{name}-stderr.log'
    status = directory / f'{name}-status.json'
    print(f'START {name}', flush=True)
    # 长运行直接落盘；超时也先回收子进程，不能接受截断日志或遗留进程。
    with stdout.open('xb', buffering=0) as output, stderr.open('xb', buffering=0) as errors:
        with subprocess.Popen(command, stdout=output, stderr=errors) as process:
            try:
                code = process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                process.kill()
                code = process.wait()
                status.write_text(json.dumps(dict(exit=code, timeout=True)), encoding='utf-8')
                raise
    status.write_text(json.dumps(dict(exit=code, timeout=False)), encoding='utf-8')
    print(f'END {name}: {code}', flush=True)
    if code:
        raise RuntimeError(f'{name} 退出{code}：{stderr.read_text(encoding="utf-8", errors="replace")[-4000:]}')
    return stdout.read_text(encoding='utf-8', errors='replace')


def inspect_execution(text, machine, names, process_status):
    """QEMU退出零不能替代客体进程成功；内核、逐个退出及完整名单必须同时匹配。"""
    identities = re.findall(r'^FORGE_LINUX_TEST_KERNEL=(.+) MACHINE=(.+)$', text, re.M)
    streams, exits, errors = decode_output(text, names)
    actual = len(identities) == 1 and identities[0][1].strip() == machine
    if not actual:
        errors.append('缺少唯一匹配的真实Linux内核身份')
    if process_status['exit'] != 0 or process_status['timeout']:
        errors.append('执行器失败或超时')
    if exits != [(name, '0') for name in names]:
        errors.append(f'客体进程退出失败或未完整结束：{exits}')
    if 'FORGE_LINUX_TEST_INIT_FAILED=' in text:
        errors.append('客体init失败')
    if 'SKIP:' in text:
        errors.append('文本跳过不能计为执行')
    return dict(identity=identities, test_exits=exits, actualLinuxExecution=actual, validation_errors=errors), streams


def decode_output(text, names):
    """按每个进程的独立流偏移读取字节；退出长度必须封闭全部输出。"""
    streams = {name: {'stdout': bytearray(), 'stderr': bytearray()} for name in names}
    exits, errors, index = [], [], 0
    kernel_seen = False
    if not names or len(set(names)) != len(names):
        errors.append('客体进程名单为空或重复')
    for line in text.splitlines():
        if line.startswith('FORGE_LINUX_TEST_KERNEL='):
            kernel_seen = True
        elif line.startswith('FORGE_LINUX_TEST_OUTPUT='):
            if not kernel_seen:
                errors.append('客体输出早于内核身份')
            match = re.fullmatch(r'FORGE_LINUX_TEST_OUTPUT=([a-z0-9_-]+) STREAM=(stdout|stderr) OFFSET=(\d+) HEX=([0-9a-f]+)', line)
            if match is None:
                errors.append('客体输出记录无效')
                continue
            name, channel, offset, data = match.groups()
            if index >= len(names) or name != names[index]:
                errors.append('客体输出不属于当前进程')
                continue
            stream = streams[name][channel]
            if int(offset) != len(stream) or len(data) % 2:
                errors.append('客体输出偏移不连续或字节截断')
                continue
            stream.extend(bytes.fromhex(data))
        elif line.startswith('FORGE_LINUX_TEST_EXIT='):
            if not kernel_seen:
                errors.append('客体退出早于内核身份')
            match = re.fullmatch(r'FORGE_LINUX_TEST_EXIT=([a-z0-9_-]+) CODE=(-?\d+) STDOUT_BYTES=(\d+) STDERR_BYTES=(\d+)', line)
            if match is None:
                errors.append('客体退出记录无效')
                continue
            name, code, stdout_bytes, stderr_bytes = match.groups()
            if index >= len(names) or name != names[index]:
                errors.append('客体退出不属于当前进程')
                continue
            if (int(stdout_bytes), int(stderr_bytes)) != (len(streams[name]['stdout']), len(streams[name]['stderr'])):
                errors.append('客体最终输出长度不匹配')
            exits.append((name, code))
            index += 1
    if index != len(names):
        errors.append('客体输出缺少完整退出')
    return streams, exits, errors


def inspect_resource_limits(text, names, requested):
    """配置必须对应每个进程的真实内核限额及回收终态；缺失、扩大或重复均失败。"""
    starts, ends, errors = [], [], []
    # init 先报告内核，随后逐进程写 LIMIT → OUTPUT* → EXIT → RESOURCE。
    # 仅分别核对起止名单，会把测试结束后才安装的限额也认作有效保护。
    steps = ((kind, name) for name in names for kind in ('LIMIT', 'EXIT', 'RESOURCE'))
    expected_step = ('KERNEL', None)
    out_of_order = False
    for line in text.splitlines():
        if requested and line.startswith('FORGE_LINUX_TEST_'):
            kind, sep, fields = line[len('FORGE_LINUX_TEST_'):].partition('=')
            if sep and kind in ('KERNEL', 'LIMIT', 'OUTPUT', 'EXIT', 'RESOURCE'):
                name = None if kind == 'KERNEL' else fields.partition(' ')[0]
                if kind == 'OUTPUT':
                    # 不重解码负载；偏移、字节数和退出码由 inspect_execution 校验。
                    out_of_order |= expected_step != ('EXIT', name)
                elif expected_step == (kind, name):
                    expected_step = next(steps, None)
                else:
                    out_of_order = True
        if line.startswith('FORGE_LINUX_TEST_LIMIT='):
            match = re.fullmatch(r'FORGE_LINUX_TEST_LIMIT=([a-z0-9_-]+) MEMORY=(max|\d+) TASKS=(max|\d+)', line.strip())
            if match is None:
                errors.append('内核资源限额记录无效')
                continue
            name, memory, tasks = match.groups()
            starts.append(dict(name=name, memory_bytes=None if memory == 'max' else int(memory),
                               tasks=None if tasks == 'max' else int(tasks)))
        elif line.startswith('FORGE_LINUX_TEST_RESOURCE='):
            match = re.fullmatch(r'FORGE_LINUX_TEST_RESOURCE=([a-z0-9_-]+) MEMORY_PEAK=(\d+) OOM_KILLS=(\d+) TASK_DENIALS=(\d+) LEFTOVER=(\d+)', line.strip())
            if match is None:
                errors.append('内核资源回收记录无效')
                continue
            name, peak, oom, denied, leftover = match.groups()
            ends.append(dict(name=name, memory_peak=int(peak), oom_kills=int(oom), task_denials=int(denied), leftover=int(leftover)))
    if requested and (out_of_order or expected_step is not None):
        errors.append('资源限额、进程输出／退出及回收必须属于当前进程并按生命周期顺序记录')
    expected = names if requested else []
    if [record['name'] for record in starts] != expected or [record['name'] for record in ends] != expected:
        errors.append('每个测试进程必须有唯一完整的限额与回收记录')
    for record in starts:
        for key in ['memory_bytes', 'tasks']:
            actual, selected = record[key], requested.get(key)
            if selected is None:
                if actual is not None:
                    errors.append('实际资源限额与未配置的策略不符')
            elif actual is None or actual <= 0 or actual > selected or (key == 'tasks' and actual != selected):
                errors.append('内核资源限额未满足请求')
    for record in ends:
        if record['leftover'] != 0:
            errors.append('测试结束时遗留后台任务')
        if requested.get('memory_bytes') and record['memory_peak'] == 0:
            errors.append('未观察到受限进程的实际内存')
    return dict(accepted=not errors, requested=requested, limits=starts, usage=ends, validation_errors=errors)


def run_image(image, config, profile_index, target, rustc, sysroot, linker, output,
              timeout=1200, memory=None, link_args=()):
    configuration = tomllib.loads(config.read_text(encoding='utf-8'))
    if profile_index is None:
        matches = [index for index, item in enumerate(configuration['targets']) if item.get('triple') == target]
        if len(matches) != 1:
            raise ValueError('目标没有唯一执行配置；请显式指定profile')
        profile_index = matches[0]
    if profile_index < 0 or profile_index >= len(configuration['targets']) or timeout <= 0:
        raise ValueError('执行配置索引或超时无效')
    profile = configuration['targets'][profile_index]
    if profile.get('triple', target) != target:
        raise ValueError('内核执行配置与init目标不同')
    inputs = image.inputs
    (output / 'test-environment.json').write_text(json.dumps(image.environment, ensure_ascii=False, indent=2),
                                                encoding='utf-8')
    for source in [Path(__file__), ROOT / 'verification/elf.py', ROOT / 'verification/linux_image.py',
                   ROOT / 'verification/fixtures/linux_test_init.rs',
                   ROOT / 'verification/fixtures/linux_test_limits.rs', config]:
        inputs.append(dict(path=str(source.resolve()), sha256=digest(source)))
    (output / 'inputs.json').write_text(json.dumps(inputs, indent=2), encoding='utf-8')
    cfg = checked([rustc, '--print', 'cfg', '--target', target], output, 'target-cfg')
    if 'target_os="linux"' not in cfg.splitlines():
        raise ValueError('init的编译目标必须是Linux')
    executable = output / 'init'
    checked([rustc, '--edition=2024', '--target', target, '--sysroot', str(sysroot.resolve()),
             f'-Clinker={linker}', *['-Clink-arg=' + arg for arg in link_args],
             '-Ctarget-feature=+crt-static', '-Copt-level=2', '-Cpanic=abort',
             str(ROOT / 'verification/fixtures/linux_test_init.rs'), '-o', str(executable)], output, 'build-init')
    init_identity = image.finish(executable)
    (output / 'inputs.json').write_text(json.dumps(inputs, indent=2), encoding='utf-8')
    initramfs = output / 'initramfs.cpio.gz'
    image.write_archive(initramfs)
    command = [profile['runner']] + [arg.replace('{initramfs}', str(initramfs.resolve())) for arg in profile['runner_args']]
    if memory is not None:
        command[command.index('-m') + 1] = memory
    kernel = Path(command[command.index('-kernel') + 1])
    kernel_hash = digest(kernel)
    # 固定摘要必须来自准备器；不能给未知内核现算一个摘要就宣称身份通过。
    provenance = json.loads((config.parent / 'kernels.json').read_text())
    expected = [item for item in provenance['kernels'] if Path(item['path']).resolve() == kernel.resolve()]
    if len(expected) != 1 or expected[0]['sha256'] != kernel_hash:
        raise ValueError('启动内核与准备器记录的身份或SHA-256不匹配')
    error = None
    try:
        text = checked(command, output, 'linux-execution', timeout)
    except (RuntimeError, subprocess.TimeoutExpired) as failure:
        error = str(failure)
        text = (output / 'linux-execution-stdout.log').read_text(encoding='utf-8', errors='replace')
    status = json.loads((output / 'linux-execution-status.json').read_text())
    execution, streams = inspect_execution(text, profile['machine'], [row[0] for row in image.tests], status)
    # 限额和回收由 init 写在串口控制流中；子进程数据仅存在于十六进制分帧内。
    limits = inspect_resource_limits(text, [row[0] for row in image.tests], image.resource_limits)
    execution['resourceLimits'] = limits
    execution['validation_errors'].extend(limits['validation_errors'])
    if error is not None:
        execution['validation_errors'].append(error)
    outputs = {}
    for name, channels in streams.items():
        outputs[name] = {}
        for channel, data in channels.items():
            path = output / f'{name}-{channel}.log'
            path.write_bytes(data)
            outputs[name][channel] = dict(path=str(path), bytes=len(data), sha256=digest(path))
    program_text = ''.join(bytes(streams[row[0]]['stdout']).decode('utf-8', errors='replace') for row in image.tests)
    return dict(execution, captured=datetime.now(timezone.utc).isoformat(), inputs=inputs, outputs=outputs,
                process=status, testEnvironment=image.environment, init_elf=init_identity,
                images={**image.test_images, **image.runtime_images},
                initramfs=dict(path=str(initramfs), sha256=digest(initramfs)),
                kernel=dict(path=str(kernel), sha256=kernel_hash)), program_text
