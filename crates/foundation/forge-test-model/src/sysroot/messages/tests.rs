use super::*;
use serde_json::json;
use std::fs;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "forge-cargo-messages-{}-{nonce}",
            std::process::id()
        ));
        for name in ["core", "compiler_builtins"] {
            fs::create_dir_all(root.join(name)).unwrap();
            for extension in ["rlib", "rmeta"] {
                fs::write(
                    root.join(name).join(format!("lib{name}.{extension}")),
                    b"fixture",
                )
                .unwrap();
            }
        }
        Self(root)
    }

    fn artifact(&self, name: &str) -> Value {
        json!({"reason":"compiler-artifact", "target":{"name":name}, "fresh":true,
               "filenames":[self.0.join(name).join(format!("lib{name}.rlib")),
                            self.0.join(name).join(format!("lib{name}.rmeta"))]})
    }

    fn parse(&self, records: &[Value]) -> Result<TargetLibraries, String> {
        let text = records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        libraries(text.as_bytes())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn cargo_artifacts_and_freshness_require_a_complete_successful_stream() {
    let fixture = Fixture::new();
    let core = fixture.artifact("core");
    let mut builtins = fixture.artifact("compiler_builtins");
    let finish = json!({"reason":"build-finished", "success":true});
    let result = fixture
        .parse(&[
            json!({"reason":"future-cargo-message"}),
            core.clone(),
            builtins.clone(),
            finish.clone(),
        ])
        .unwrap();
    assert!(result.fresh);
    assert_ne!(
        result.core.rlib.parent(),
        result.compiler_builtins.rlib.parent()
    );
    builtins["fresh"] = false.into();
    assert!(
        !fixture
            .parse(&[core.clone(), builtins.clone(), finish.clone()])
            .unwrap()
            .fresh
    );
    // 截断、伪成功、重复产物和终态之后的库不能被误认为可复用缓存。
    for records in [
        vec![core.clone(), builtins.clone()],
        vec![core.clone(), finish.clone()],
        vec![
            core.clone(),
            builtins.clone(),
            json!({"reason":"build-finished", "success":false}),
        ],
        vec![core.clone(), core.clone(), builtins.clone(), finish.clone()],
        vec![finish.clone(), core.clone(), builtins.clone()],
        vec![
            core.clone(),
            builtins.clone(),
            finish.clone(),
            finish.clone(),
        ],
    ] {
        assert!(fixture.parse(&records).is_err());
    }
    assert!(libraries(b"{truncated").is_err());
}

#[test]
fn success_and_fresh_flags_do_not_replace_valid_output_files() {
    let fixture = Fixture::new();
    let core = fixture.artifact("core");
    let builtins = fixture.artifact("compiler_builtins");
    let finish = json!({"reason":"build-finished", "success":true});
    let mut ambiguous = core.clone();
    ambiguous["filenames"] = json!([core["filenames"][0], core["filenames"][0]]);
    assert!(
        fixture
            .parse(&[ambiguous, builtins.clone(), finish.clone()])
            .is_err()
    );
    let mut missing_metadata = core.clone();
    missing_metadata["filenames"] = json!([core["filenames"][0]]);
    assert!(
        fixture
            .parse(&[missing_metadata, builtins.clone(), finish.clone()])
            .is_err()
    );
    let mut malformed = core.clone();
    malformed["filenames"] = json!([17, core["filenames"][0]]);
    assert!(
        fixture
            .parse(&[malformed, builtins.clone(), finish.clone()])
            .is_err()
    );
    fs::remove_file(fixture.0.join("core/libcore.rlib")).unwrap();
    assert!(fixture.parse(&[core, builtins, finish]).is_err());
}
