//! 标准库交互的独立常量契约；同一源码分别经Forge与LLVM编译并实际运行。
use std::cell::RefCell;
use std::io::{Read, Write};
use std::sync::{Arc, Barrier, Mutex};

thread_local! {
    static THREAD_VALUE: RefCell<String> = RefCell::new(String::from("parent"));
}

#[test]
fn allocation_strings_and_formatting() {
    let text = format!("{}:{}:{}", "中文", -123i64, 3.25f64);
    assert_eq!(text, "中文:-123:3.25");
    let mut values = Vec::with_capacity(1);
    values.extend(1..=10u64);
    assert_eq!(values.iter().sum::<u64>(), 55);
    values.reserve(1000);
    assert_eq!(values[9], 10);
}

#[test]
fn ordered_and_hashed_collections() {
    let mut map = std::collections::HashMap::new();
    map.insert("first", 7u64);
    map.insert("second", 11);
    assert_eq!(map.values().sum::<u64>(), 18);
    assert_eq!(map.remove("first"), Some(7));
    let ordered = std::collections::BTreeMap::from([(3u32, 9u32), (1, 7), (2, 8)]);
    assert_eq!(
        ordered.into_iter().collect::<Vec<_>>(),
        [(1, 7), (2, 8), (3, 9)]
    );
}

#[test]
fn wide_integer_parse_and_return_boundaries() {
    let value = "340282366920938463463374607431768211455"
        .parse::<u128>()
        .unwrap();
    assert_eq!(value, u128::MAX);
    assert_eq!(
        format!("{value}"),
        "340282366920938463463374607431768211455"
    );
    assert_eq!(value.checked_add(1), None);
    assert_eq!(value.wrapping_add(1), 0);
    let signed = "-170141183460469231731687303715884105728"
        .parse::<i128>()
        .unwrap();
    assert_eq!(signed, i128::MIN);
    assert_eq!(
        format!("{signed}"),
        "-170141183460469231731687303715884105728"
    );
}

#[test]
fn closures_dynamic_dispatch_and_sorting() {
    let functions: [Box<dyn Fn(i64) -> i64>; 2] = [Box::new(|x| x + 3), Box::new(|x| x * 5)];
    assert_eq!(functions.iter().map(|f| f(7)).sum::<i64>(), 45);
    let mut values = [(2, 7), (1, 3), (2, 5)];
    values.sort_by_key(|&(a, b)| (a, b));
    assert_eq!(values, [(1, 3), (2, 5), (2, 7)]);
}

#[test]
fn scope_drop_order() {
    struct Record<'a>(u32, &'a RefCell<Vec<u32>>);
    impl Drop for Record<'_> {
        fn drop(&mut self) {
            self.1.borrow_mut().push(self.0);
        }
    }
    let events = RefCell::new(Vec::new());
    {
        let _first = Record(1, &events);
        let _second = Record(2, &events);
        let _third = Record(3, &events);
    }
    assert_eq!(*events.borrow(), [3, 2, 1]);
}

#[test]
fn filesystem_bytes_and_unicode_paths() {
    let path = std::env::temp_dir().join(format!("forge-中文-{}.txt", std::process::id()));
    std::fs::write(&path, "标准库\nabc").unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(bytes, "标准库\nabc".as_bytes());
}

#[test]
fn threads_share_synchronized_state() {
    let values = Arc::new(Mutex::new(Vec::new()));
    let ready = Arc::new(Barrier::new(3));
    let mut workers = Vec::new();
    for index in [7u32, 11] {
        let values = values.clone();
        let ready = ready.clone();
        workers.push(std::thread::spawn(move || {
            ready.wait();
            values.lock().unwrap().push(index);
        }));
    }
    ready.wait();
    for worker in workers {
        worker.join().unwrap();
    }
    let mut values = values.lock().unwrap();
    values.sort_unstable();
    assert_eq!(*values, [7, 11]);
}

#[test]
fn thread_local_values_keep_independent_ownership() {
    THREAD_VALUE.with(|value| assert_eq!(&*value.borrow(), "parent"));
    let child = std::thread::spawn(|| {
        THREAD_VALUE.with(|value| *value.borrow_mut() = String::from("child"));
        THREAD_VALUE.with(|value| value.borrow().clone())
    });
    assert_eq!(child.join().unwrap(), "child");
    THREAD_VALUE.with(|value| assert_eq!(&*value.borrow(), "parent"));
}

#[test]
fn loopback_tcp_owns_streams_across_threads() {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut input = [0u8; 4];
        stream.read_exact(&mut input).unwrap();
        assert_eq!(&input, b"ping");
        stream.write_all(b"pong").unwrap();
    });
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream.write_all(b"ping").unwrap();
    let mut output = [0u8; 4];
    stream.read_exact(&mut output).unwrap();
    assert_eq!(&output, b"pong");
    worker.join().unwrap();
}

#[test]
fn process_child_marker() {
    println!("FORGE_STDLIB_CHILD_OK");
}

#[test]
fn child_process_pipe_and_status() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "process_child_marker", "--nocapture"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("FORGE_STDLIB_CHILD_OK"));
}
