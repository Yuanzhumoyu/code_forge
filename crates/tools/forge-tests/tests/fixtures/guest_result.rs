//! 独立进程夹具不使用接收端编码器，也不带 libtest 的 stdout 文本。
use std::io::Write;

fn main() {
    let mode = std::env::args().nth(1).expect("mode");
    let mut record = b"FGRS\x01\x08\0\0\x21\x43\x65\x87\x0d\x0a\x00\xff".to_vec();
    eprintln!("guest-result-probe: {mode}");
    match mode.as_str() {
        "empty" => record.clear(),
        "partial" => record.truncate(15),
        "version" => record[4] = 2,
        "length" => record[5] = 4,
        "extra" => record.push(0),
        "duplicate" => record.extend_from_within(..),
        "hardware-error" => record = b"FGER\x01\x08\0\0\x07\0\0\0\0\0\0\0".to_vec(),
        "stderr" => std::io::stderr().write_all(&vec![b'e'; 65537]).unwrap(),
        "stdout-live" | "stderr-live" => {
            if mode == "stdout-live" {
                std::io::stdout().write_all(&[0; 17]).unwrap();
                std::io::stdout().flush().unwrap();
            } else {
                std::io::stderr().write_all(&vec![b'e'; 65537]).unwrap();
            }
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        "timeout" => {
            let heartbeat = std::env::args().nth(2).expect("heartbeat path");
            for tick in 0u64.. {
                std::fs::write(&heartbeat, tick.to_le_bytes()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        "success" | "failure" => {}
        _ => panic!("unknown mode {mode}"),
    }
    std::io::stdout().write_all(&record).unwrap();
    std::io::stdout().flush().unwrap();
    if mode == "failure" {
        // 旧返回通道会把工具自己的错误码 42 当作客体答案。
        std::process::exit(42);
    }
}
