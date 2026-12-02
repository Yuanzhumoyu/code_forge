"""在配置的真实 Linux 内核中执行已有 Rust 测试程序，核对逐项事件和退出状态。"""
import argparse
import json
from pathlib import Path
import re

from linux_execution import digest, run_image
from linux_image import LinuxImage

def inspect_events(text, expected_suites, required_matrices=()):
    """先完整采集生命周期和缺测，再判定验收；真实失败不能丢失后续套件证据。"""
    suites, matrices, errors, failed, omissions = [], {}, [], [], []
    active = None

    def number(event, key):
        value = event[key]
        if not (type(value) is int and value >= 0):
            raise ValueError(f"{key}必须是非负整数")
        return value

    def captured_output(event):
        for captured in (event.get('stdout', ''), event.get('stderr', '')):
            if not (isinstance(captured, str)):
                raise ValueError("捕获输出必须是字符串")
            for record in captured.splitlines():
                record = record.strip()
                if record.startswith('FORGE-TEST-EVENT '):
                    matrix = json.loads(record.removeprefix('FORGE-TEST-EVENT '))
                    if not (set(matrix) == {'version', 'matrix', 'cases'} and type(matrix['version']) is int and matrix['version'] == 1):
                        raise ValueError('Linux执行契约不满足')
                    key = matrix['matrix']
                    if not (isinstance(key, str) and key.strip() and key not in matrices):
                        raise ValueError("矩阵名称为空或重复")
                    if not (isinstance(matrix['cases'], list) and matrix['cases']):
                        raise ValueError("矩阵没有用例")
                    names = set()
                    for case in matrix['cases']:
                        if not (set(case) == {'name', 'outcome'}):
                            raise ValueError('Linux执行契约不满足')
                        name = case['name']
                        if not (isinstance(name, str) and name.strip() and name not in names):
                            raise ValueError("矩阵用例为空或重复")
                        names.add(name)
                        outcome = case['outcome']
                        status = outcome['status']
                        if status in ('executed', 'compiled', 'checked'):
                            if not (set(outcome) == {'status'}):
                                raise ValueError('Linux执行契约不满足')
                        else:
                            if not (status in ('unsupported', 'unavailable', 'failed')):
                                raise ValueError("未知矩阵结果")
                            if not (set(outcome) == {'status', 'reason'}):
                                raise ValueError('Linux执行契约不满足')
                            if not (isinstance(outcome['reason'], str) and outcome['reason'].strip()):
                                raise ValueError("矩阵缺测没有原因")
                            omissions.append(f"{event['name']}/{key}/{name}: {status}: {outcome['reason']}")
                    matrices[key] = matrix
                elif record.startswith(('SKIP', '[skip]', 'ASM-EXEC-SKIP', 'ASM-CORPUS-MISSING',
                                        'MATRIX-SKIP', 'UNSUPPORTED')) or (record.startswith('[') and '] SKIP' in record):
                    omissions.append(f"{event['name']}: {record}")

    for index, line in enumerate(text.splitlines(), 1):
        if not line.lstrip().startswith('{'):
            continue
        try:
            event = json.loads(line)
            kind, status = event.get('type'), event.get('event')
            if kind == 'suite' and status == 'started':
                if not (active is None):
                    raise ValueError("前一套件尚未结束")
                active = {'expected': number(event, 'test_count'), 'started': set(), 'finished': set(),
                          'ok': 0, 'failed': 0, 'ignored': 0}
            elif kind == 'test':
                if not (active is not None):
                    raise ValueError("测试缺少套件起点")
                name = event['name']
                if not (isinstance(name, str) and name.strip()):
                    raise ValueError("测试没有名字")
                if status == 'started':
                    if not (name not in active['started'] | active['finished']):
                        raise ValueError("重复测试起点")
                    active['started'].add(name)
                elif status == 'timeout':
                    if not (name in active['started']):
                        raise ValueError("超时提醒没有活动测试")
                else:
                    if not (status in ('ok', 'failed', 'ignored')):
                        raise ValueError("未知测试结果")
                    if not (name not in active['finished'] and (status == 'ignored' or name in active['started'])):
                        raise ValueError("重复或缺少起点的结果")
                    active['started'].discard(name)
                    active['finished'].add(name)
                    active[status] += 1
                    if status == 'failed':
                        failed.append(event)
                    elif status == 'ignored':
                        omissions.append(f"ignored: {name}: {event.get('message', '未声明原因')}")
                    captured_output(event)
            elif kind == 'suite' and status in ('ok', 'failed'):
                if not (active is not None and not active['started']):
                    raise ValueError("套件缺少起点或有未结束测试")
                counts = tuple(number(event, key) for key in ('passed', 'failed', 'ignored'))
                if not (counts == tuple(active[key] for key in ('ok', 'failed', 'ignored'))):
                    raise ValueError("套件计数与逐项结果不一致")
                if not (len(active['finished']) == active['expected'] > 0):
                    raise ValueError("套件没有完整执行")
                if not (number(event, 'measured') == 0 and (status == 'ok') == (counts[1] == 0)):
                    raise ValueError("套件状态不一致")
                number(event, 'filtered_out')
                suites.append(event)
                active = None
            else:
                raise ValueError(f"未知测试事件：{event}")
        except (KeyError, TypeError, ValueError, AttributeError) as error:
            errors.append(f"第{index}行：{error}")
    if active is not None or len(suites) != expected_suites or expected_suites <= 0:
        errors.append('套件必须完整结束')
    if failed:
        errors.append(f'实际测试失败{len(failed)}项')
    if omissions:
        errors.append('存在忽略、缺测或矩阵失败')
    if any(suite['filtered_out'] for suite in suites):
        errors.append('完整测试集合不能包含过滤项')
    for name in required_matrices:
        if name not in matrices or any(case['outcome']['status'] != 'executed' for case in matrices[name]['cases']):
            errors.append(f'缺少完整必需执行证据：{name}')
    return {'accepted': not errors, 'suites': suites, 'matrices': list(matrices.values()),
            'failed_tests': failed, 'omissions': omissions, 'validation_errors': errors}


def accept_events(text, expected_suites, required_matrices=()):
    """完整libtest生命周期和每项必需执行证据必须成立。"""
    report = inspect_events(text, expected_suites, required_matrices)
    if not (report['accepted']):
        raise ValueError(report['validation_errors'])
    return report['suites'], report['matrices']


def binding(value):
    """命令行统一使用客体名称=本地路径，路径中的后续等号保留。"""
    name, separator, path = value.partition('=')
    if not separator or not name or not path:
        raise argparse.ArgumentTypeError('请使用客体名称=本地文件路径，名称与路径都不能为空')
    return name, Path(path)

def environment_binding(value):
    name, separator, content = value.partition('=')
    if not separator:
        raise argparse.ArgumentTypeError('请使用环境变量名=值；值允许为空或包含等号')
    return name, content


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--profile", type=int, default=0)
    parser.add_argument("--target", required=True)
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--linker", required=True)
    parser.add_argument("--sysroot", type=Path, required=True)
    parser.add_argument("--test", type=binding, action="append", required=True, metavar="NAME=EXECUTABLE")
    parser.add_argument("--runtime", type=binding, action="append", default=[], metavar="GUEST=ELF",
                        help="显式提供客体加载器、共享库或插件，依赖闭包必须完整")
    parser.add_argument("--input", type=binding, action="append", default=[], metavar="GUEST=FILE")
    parser.add_argument("--env", type=environment_binding, action="append", default=[], metavar="NAME=VALUE",
                        help="显式传给所有测试子进程的客体环境变量")
    parser.add_argument("--matrix", action="append", default=[], help="必须实际执行的矩阵名称")
    parser.add_argument("--timeout", type=int, default=1200)
    parser.add_argument("--memory", help="覆盖执行配置的客体内存；只修改已存在的 -m 参数")
    parser.add_argument("--max-memory-bytes", type=int, help="每个测试进程及子任务的cgroup工作内存限额，单位字节")
    parser.add_argument("--max-tasks", type=int, help="每个测试进程及子任务的cgroup任务数上限，线程也计入")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    image = LinuxImage()
    try:
        image.set_resource_limits(args.max_memory_bytes, args.max_tasks)
        for name, executable in args.test:
            image.add_test(name, executable)
        for guest, local in args.runtime:
            image.add_runtime(guest, local)
        for guest, local in args.input:
            image.add_input(guest, local)
        for name, value in args.env:
            image.add_environment(name, value)
        image.validate()
    except (OSError, ValueError) as error:
        parser.error(f'客体映像准备失败：{error}')
    image.inputs.append(dict(path=str(Path(__file__).resolve()), sha256=digest(Path(__file__))))
    execution, text = run_image(image, args.config, args.profile, args.target, args.rustc,
                                args.sysroot, args.linker, args.output, args.timeout, args.memory)
    evidence = inspect_events(text, len(image.tests), args.matrix)
    errors = evidence['validation_errors']
    errors.extend(execution['validation_errors'])
    report = {**evidence, **execution, "accepted": not errors, 'validation_errors': errors,
              "tests": sum(item['passed'] for item in evidence['suites']),
              "fullArchitectureMatrixAccepted": False, "completeGoalAccepted": False}
    (args.output / "result.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps(report, ensure_ascii=False))
    if not report['accepted']:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
