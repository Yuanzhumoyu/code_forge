use super::*;

#[test]
fn complete_record_preserves_bits_and_rejects_partial_or_extra_data() {
    let record = [
        b"FGRS\x01\x08\0\0".as_slice(),
        &0xff00_0a0d_8765_4321u64.to_le_bytes(),
    ]
    .concat();
    assert_eq!(decode(&record).unwrap(), 0xff00_0a0d_8765_4321);
    for length in 0..record.len() {
        assert!(decode(&record[..length]).is_err());
    }
    assert!(decode(&[record.clone(), vec![0]].concat()).is_err());
    assert!(decode(&[record.clone(), record.clone()].concat()).is_err());
    for at in 0..HEADER.len() {
        let mut invalid = record.clone();
        invalid[at] ^= 1;
        assert!(decode(&invalid).is_err());
    }
}

#[test]
fn hardware_exception_record_is_never_accepted_as_a_return_value() {
    for code in [7u64, 0x9600_004f, u64::MAX] {
        let record = [ERROR_HEADER.as_slice(), &code.to_le_bytes()].concat();
        assert_eq!(decode(&record).unwrap_err(), format!("客体异常：{code:#x}"));
        for length in 0..record.len() {
            assert!(decode(&record[..length]).is_err());
        }
        assert!(decode(&[record, vec![0]].concat()).is_err());
    }
}

struct Fixture(Files);

impl Fixture {
    fn executable(&self) -> PathBuf {
        self.0
            .0
            .join(format!("probe{}", std::env::consts::EXE_SUFFIX))
    }

    fn build() -> Self {
        let fixture = Self(Files::new().unwrap());
        let output = Command::new("rustc")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/guest_result.rs"))
            .args(["--edition=2024", "-C", "debuginfo=0", "-o"])
            .arg(fixture.executable())
            .output()
            .expect("build process fixture");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fixture
    }

    fn run(&self, mode: &str, timeout: Duration) -> Result<u64, String> {
        let mut directory = PathBuf::new();
        let result = run(
            b"fixture image",
            |kernel| {
                directory = kernel.parent().unwrap().to_path_buf();
                assert_eq!(fs::read(kernel).unwrap(), b"fixture image");
                let mut command = Command::new(self.executable());
                command.arg(mode).arg(self.0.0.join("heartbeat"));
                command
            },
            timeout,
        );
        assert!(
            !directory.exists(),
            "{mode} left files in {}",
            directory.display()
        );
        result
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for path in [
            self.executable(),
            self.0.0.join("probe.pdb"),
            self.0.0.join("heartbeat"),
        ] {
            let _ = fs::remove_file(path);
        }
    }
}

#[test]
fn process_status_protocol_limits_and_timeout_are_independent() {
    let fixture = Fixture::build();
    assert_eq!(
        fixture.run("success", timeout()).unwrap(),
        0xff00_0a0d_8765_4321
    );
    for mode in [
        "empty",
        "partial",
        "version",
        "length",
        "extra",
        "duplicate",
        "hardware-error",
        "failure",
    ] {
        let error = fixture.run(mode, timeout()).unwrap_err();
        assert!(
            error.contains(&format!("guest-result-probe: {mode}")),
            "{error}"
        );
        if mode == "failure" {
            assert!(error.contains("执行器失败"), "{error}");
        }
        if mode == "hardware-error" {
            assert!(error.contains("客体异常：0x7"), "{error}");
        }
    }
    let error = fixture.run("stderr", timeout()).unwrap_err();
    assert!(error.contains("超过"), "{error}");
    for mode in ["stdout-live", "stderr-live"] {
        let error = fixture.run(mode, timeout()).unwrap_err();
        assert!(error.contains("超过"), "{error}");
    }

    let started = Instant::now();
    let error = fixture.run("timeout", Duration::from_secs(2)).unwrap_err();
    assert!(error.contains("超时"), "{error}");
    assert!(error.contains("guest-result-probe: timeout"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(10));
    // 心跳停止才证明超时回收了真实进程，不能仅以返回 Err 代替终止验证。
    let heartbeat = fixture.0.0.join("heartbeat");
    let stopped = fs::read(&heartbeat).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(fs::read(heartbeat).unwrap(), stopped);
}

#[test]
fn spawn_failure_cleans_the_exclusive_run_directory() {
    let mut directory = PathBuf::new();
    let error = run(
        b"fixture image",
        |kernel| {
            directory = kernel.parent().unwrap().to_path_buf();
            Command::new(directory.join("missing-executor"))
        },
        timeout(),
    )
    .unwrap_err();
    assert!(error.contains("启动执行器"), "{error}");
    assert!(!directory.exists(), "{}", directory.display());
}
