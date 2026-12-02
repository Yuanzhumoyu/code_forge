"""执行一个完整Linux程序，向调用者只交付其stdout；原始内核和执行日志另行保留。"""
import argparse
import contextlib
import json
from pathlib import Path
import sys
import subprocess
import time

from linux_execution import digest, run_image
from linux_image import LinuxImage


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', type=Path, required=True)
    parser.add_argument('--profile', type=int, help='默认按目标triple选择唯一内核配置')
    parser.add_argument('--target', required=True)
    parser.add_argument('--sysroot', type=Path, required=True)
    parser.add_argument('--linker', required=True)
    parser.add_argument('--link-arg', action='append', default=[])
    parser.add_argument('--runtime-config', type=Path, required=True, help='GNU准备器交付的config.json')
    parser.add_argument('--output', type=Path, required=True, help='每次调用创建独立子目录，不覆盖日志')
    parser.add_argument('--memory', help='覆盖客体-m配置')
    parser.add_argument('--timeout', type=int, default=120)
    parser.add_argument('--program', type=Path, required=True)
    args = parser.parse_args()
    output = args.output.resolve() / f'run-{time.time_ns()}'
    output.mkdir(parents=True, exist_ok=False)
    result = dict(status='running', accepted=False, fullAuditAccepted=False)
    try:
        runtime = json.loads(args.runtime_config.read_text())
        if runtime['target'] != args.target:
            raise ValueError('GNU运行库目标与程序编译目标不同')
        image = LinuxImage()
        image.inputs.append(dict(path=str(Path(__file__).resolve()),
                                 sha256=digest(Path(__file__))))
        image.add_program('program', args.program)
        for name, path in runtime['runtime'].items():
            image.add_runtime(name, path)
        image.validate()
        # 执行器自身的 START/END 进入审计日志，不能冒充客体 stderr。
        with ((output / 'runner-progress.log').open('x', encoding='utf-8') as progress,
              contextlib.redirect_stdout(progress)):
            execution, text = run_image(image, args.config, args.profile, args.target, 'rustc',
                args.sysroot, args.linker, output, args.timeout, args.memory, args.link_arg)
        result.update(execution)
        if execution['validation_errors']:
            raise ValueError(execution['validation_errors'])
        result.update(status='terminal', accepted=True, target=args.target)
        # 串口日志与程序两个流各有原始记录；二进制写入避免宿主换行或Unicode转换。
        sys.stdout.buffer.write((output / 'program-stdout.log').read_bytes())
        sys.stderr.buffer.write((output / 'program-stderr.log').read_bytes())
    except (OSError, ValueError, RuntimeError, KeyError, IndexError, TypeError, subprocess.SubprocessError) as error:
        result.update(status='terminal', accepted=False, error=str(error))
        print(f'{error}; 日志：{output}', file=sys.stderr)
    finally:
        (output / 'result.json').write_text(json.dumps(result, ensure_ascii=False, indent=2)+'\n', encoding='utf-8')
    return 0 if result['accepted'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
