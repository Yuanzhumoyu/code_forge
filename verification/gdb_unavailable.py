"""独立复核运行时撤销动态对象位置的消费者行为，完整保留失败及恢复结果。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent.parent


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', required=True)
    parser.add_argument('--debugger', required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    inputs = [ROOT / 'verification/gdb_unavailable.py',
              ROOT / 'verification/fixtures/dwarf_unavailable.S',
              ROOT / 'verification/fixtures/dwarf_unavailable.c']
    baseline = [{'path': str(path), 'sha256': digest(path)} for path in inputs]
    (output / 'baseline.json').write_text(json.dumps(baseline, indent=2), encoding='utf-8')
    commands, results = [], []

    def run(name, command):
        commands.append({'name': name, 'command': command})
        (output / 'commands.json').write_text(json.dumps(commands, indent=2), encoding='utf-8')
        print('START ' + name, flush=True)
        process = None
        try:
            process = subprocess.Popen(command, cwd=output, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                       creationflags=subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0)
            try:
                stdout, stderr = process.communicate(timeout=30)
                timeout = False
            except subprocess.TimeoutExpired:
                # 只终止本次拥有的工具句柄，并从原句柄等待终结，不重新启动该用例。
                process.kill()
                stdout, stderr = process.communicate()
                timeout = True
            code = process.returncode
        except OSError as error:
            code, stdout, stderr, timeout = None, b'', str(error).encode(), False
        (output / (name + '.stdout')).write_bytes(stdout)
        (output / (name + '.stderr')).write_bytes(stderr)
        log = (stdout + stderr).decode('utf-8', errors='replace').replace('\r\n', '\n')
        commands[-1].update(pid=process.pid if process else None, exit=code, timeout=timeout)
        (output / 'commands.json').write_text(json.dumps(commands, indent=2), encoding='utf-8')
        print(f'END {name}: exit={code} timeout={timeout}', flush=True)
        return code, log, timeout

    # 入口程序属于当前C工具链的实际平台，不根据ISA名称选择数据布局。
    executable = output / 'probe.bin'
    stage = 'identity'
    accepted = False
    (output / 'result.json').write_text(json.dumps({'accepted': False, 'stage': stage}), encoding='utf-8')
    compiler, _, _ = run('compiler-identity', [args.compiler, '--version'])
    debugger, _, _ = run('debugger-identity', [args.debugger, '--version'])
    if compiler == 0 and debugger == 0:
        stage = 'build'
        code, _, _ = run('build', [args.compiler, '-g', '-gdwarf-5', '-O0',
                                  str(inputs[2]), str(inputs[1]), '-o', str(executable)])
        if code == 0 and executable.is_file():
            stage = 'execute'
            for variable in ('conditional_empty', 'conditional_piece0', 'conditional_piece8'):
                for projection in ('whole', 'tail'):
                    name = variable + '-' + projection
                    query = variable if projection == 'whole' else variable + '.tail'
                    script = output / (name + '.gdb')
                    script.write_text(f'''set pagination off
set confirm off
set charset UTF-8
set language c
break main
run
if {variable}.prefix != 11 || {variable}.tail != 29 || sizeof({variable}) != 8
  quit 41
end
printf "LIVE_OK\\n"
set probe_valid = 0
printf "UNAVAILABLE_BEGIN\\n"
print {query}
printf "UNAVAILABLE_END\\n"
set probe_valid = 1
if {variable}.prefix != 11 || {variable}.tail != 29 || sizeof({variable}) != 8
  quit 42
end
printf "RECOVERED_OK\\n"
continue
''', encoding='utf-8')
                    code, log, timeout = run(name, [args.debugger, '-q', '-batch', '-x',
                                                    str(script), str(executable)])
                    begin = log.find('UNAVAILABLE_BEGIN\n')
                    end = log.find('UNAVAILABLE_END\n', begin)
                    unavailable = log[begin + len('UNAVAILABLE_BEGIN\n'):end] if begin >= 0 and end > begin else ''
                    errors = [item for item in ('internal-error:', 'DWARF Error', 'Error in sourced command',
                                               'error reading variable:', 'access outside bounds')
                              if item in log]
                    # 整个查询结果必须明确不可用；部分字段失败或读取错误不能冒充成功。
                    unavailable_value = re.fullmatch(r'\$\d+\s*=\s*<(?:optimized out|unavailable)>\s*',
                                                     unavailable.strip()) is not None
                    passed = (code == 0 and not timeout and not errors
                              and 'LIVE_OK\n' in log and 'RECOVERED_OK\n' in log
                              and unavailable_value
                              and 'exited normally' in log)
                    results.append({'variable': variable, 'projection': projection, 'exit': code,
                                    'timeout': timeout, 'liveAccepted': 'LIVE_OK\n' in log,
                                    'recoveryAccepted': 'RECOVERED_OK\n' in log,
                                    'unavailableOutput': unavailable, 'unavailableValueAccepted': unavailable_value,
                                    'errors': errors, 'accepted': passed})
            accepted = len(results) == 6 and all(item['accepted'] for item in results)
    drift = [item['path'] for item in baseline if digest(Path(item['path'])) != item['sha256']]
    result = {'accepted': accepted and not drift, 'stage': stage, 'results': results,
              'sourceDrift': drift, 'usesForge': False, 'runtimeConditionalLocations': True,
              'productionInvalidLayoutAccepted': False, 'fullArchitectureMatrixAccepted': False,
              'completeGoalAccepted': False}
    (output / 'result.json').write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding='utf-8')
    print(json.dumps(result, ensure_ascii=False), flush=True)
    return 0 if result['accepted'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
