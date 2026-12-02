use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Backend {
    name: &'static str,
    drops: Arc<AtomicUsize>,
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

impl ErasedCompiler for Backend {
    fn name(&self) -> &str {
        self.name
    }

    fn isa(&self) -> &str {
        "shared_isa"
    }

    fn compile(
        &self,
        _: &crate::FunctionRequest<'_>,
    ) -> Result<crate::CompiledArtifact, forge_ir::IrError> {
        unreachable!("注册测试不执行编译")
    }
}

fn backend(name: &'static str) -> Arc<dyn ErasedCompiler> {
    Arc::new(Backend {
        name,
        drops: Arc::new(AtomicUsize::new(0)),
    })
}

#[test]
fn cancelled_registration_leaves_no_indexes() {
    let registry = Registry::new();
    let pending = registry
        .prepare_backend(backend("demo"), &["demo64".into()])
        .unwrap();
    drop(pending);
    assert!(!registry.contains("demo"));
    assert!(registry.backend_for_target("demo64-unknown-none").is_none());
    assert!(registry.target_entries().is_empty());
    registry
        .register_backend(backend("demo"), &["demo64".into()])
        .unwrap();
    assert_eq!(
        registry
            .backend_for_target("demo64-unknown-none")
            .unwrap()
            .name(),
        "demo"
    );
}

#[test]
fn conflicts_cannot_replace_backend_or_publish_partial_prefixes() {
    let registry = Registry::new();
    let original = backend("first");
    registry
        .register_backend(original.clone(), &["demo".into()])
        .unwrap();
    assert!(
        registry
            .register_backend(backend("first"), &["other".into()])
            .is_err()
    );
    for prefix in ["demo", "dem", "demo64"] {
        assert!(
            registry
                .register_backend(backend("second"), &["a-valid".into(), prefix.into()])
                .is_err()
        );
        assert!(!registry.contains("second"));
        assert!(registry.backend_for_target("a-valid-target").is_none());
    }
    assert!(Arc::ptr_eq(&original, &registry.lookup("first").unwrap()));
    assert_eq!(
        registry.target_entries(),
        vec![("first".into(), "demo".into())]
    );
}

#[test]
fn invalid_metadata_never_publishes() {
    let registry = Registry::new();
    for name in ["", " bad", "bad\nname"] {
        assert!(registry.register_backend(backend(name), &[]).is_err());
    }
    for targets in [
        vec!["".into()],
        vec!["bad prefix".into()],
        vec!["dup".into(), "dup".into()],
    ] {
        assert!(
            registry
                .register_backend(backend("demo"), &targets)
                .is_err()
        );
    }
    assert!(!registry.contains("demo"));
    assert!(registry.target_entries().is_empty());
}

#[test]
fn last_backend_owner_controls_release() {
    let registry = Registry::new();
    let drops = Arc::new(AtomicUsize::new(0));
    registry
        .register_backend(
            Arc::new(Backend {
                name: "demo",
                drops: drops.clone(),
            }),
            &[],
        )
        .unwrap();
    let handle = registry.lookup("demo").unwrap();
    drop(registry);
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    assert_eq!(handle.name(), "demo");
    drop(handle);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn concurrent_conflicting_registration_has_one_winner() {
    let registry = Registry::new();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let attempts: Vec<_> = ["one", "two"]
            .into_iter()
            .map(|name| {
                let registry = &registry;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    registry
                        .register_backend(backend(name), &["shared".into()])
                        .is_ok()
                })
            })
            .collect();
        assert_eq!(
            attempts
                .into_iter()
                .map(|h| usize::from(h.join().unwrap()))
                .sum::<usize>(),
            1
        );
    });
    let winner = registry.backend_for_target("shared-target").unwrap();
    assert!(Arc::ptr_eq(
        &winner,
        &registry.lookup(winner.name()).unwrap()
    ));
    assert_eq!(registry.target_entries().len(), 1);
}

#[test]
fn target_selection_retains_distinct_backends_for_the_same_isa() {
    let registry = Registry::new();
    let one = backend("vendor_one");
    let two = backend("vendor_two");
    registry
        .register_backend(one.clone(), &["one16".into()])
        .unwrap();
    registry
        .register_backend(two.clone(), &["two32".into()])
        .unwrap();
    let selected_one = registry.backend_for_target("one16-vendor-none").unwrap();
    let selected_two = registry.backend_for_target("two32-vendor-none").unwrap();
    assert!(Arc::ptr_eq(&one, &selected_one));
    assert!(Arc::ptr_eq(&two, &selected_two));
    drop(registry);
    assert_eq!(selected_one.isa(), selected_two.isa());
    assert_ne!(selected_one.name(), selected_two.name());
}
