use super::*;
use code_forge::backend::{MachineCompiler, Registry, x86};
use code_forge::ir::FuncRef;

#[test]
fn captured_named_backend_keeps_its_actual_abi_and_object_rules() {
    let registry = Registry::new();
    let compiler = Arc::new(
        MachineCompiler::new(Arc::new(x86::TargetMachine::new())).with_name("vendor_rustc_backend"),
    );
    let lifetime = Arc::downgrade(&compiler);
    registry
        .register_backend(compiler, &["vendor".into()])
        .unwrap();
    let selected = registry.backend_for_target("vendor-system").unwrap();
    let compilation =
        Compilation::capture(selected, "x86_64-pc-windows-msvc", Default::default()).unwrap();
    drop(registry);
    assert!(lifetime.upgrade().is_some());
    assert_eq!(compilation.isa(), "x86_64");
    assert_eq!(
        compilation
            .abi()
            .resolve_frontend(compilation.isa(), "x86_64-pc-windows-msvc", "rustc", "C",)
            .unwrap(),
        "win64"
    );
    assert!(!compilation.object_link().is_empty());
    let source =
        code_forge::ir::text::parse_module("define win64 i32 @answer() { entry: ret i32 42 }")
            .unwrap();
    let artifact = compilation
        .compile_artifact(source.get_function(FuncRef::new(0)), &object_options())
        .unwrap();
    assert_eq!(artifact.function.target.isa(), compilation.isa());
    assert_eq!(*artifact.object_link, *compilation.object_link());
    assert_eq!(
        artifact.function.target.object_target(),
        object_options().object_target()
    );
    drop(compilation);
    assert!(lifetime.upgrade().is_none());
}

struct WrongIsa(MachineCompiler<x86::TargetMachine>);
impl ErasedCompiler for WrongIsa {
    fn name(&self) -> &str {
        "other_vendor"
    }
    fn isa(&self) -> &str {
        "other_isa"
    }
    fn compile(
        &self,
        request: &FunctionRequest<'_>,
    ) -> Result<CompiledArtifact, code_forge::ir::IrError> {
        self.0.compile(request)
    }
}

#[test]
fn response_from_another_isa_is_rejected_before_export() {
    let compilation = Compilation::capture(
        Arc::new(WrongIsa(MachineCompiler::new(Arc::new(
            x86::TargetMachine::new(),
        )))),
        "x86_64-pc-windows-msvc",
        Default::default(),
    )
    .unwrap();
    let source =
        code_forge::ir::text::parse_module("define win64 void @empty() { entry: ret void }")
            .unwrap();
    let error = compilation
        .compile_artifact(source.get_function(FuncRef::new(0)), &CompileOptions::off())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("compiled target differs from requested target"),
        "{error}"
    );
}

struct ChangedResponse {
    compiler: MachineCompiler<x86::TargetMachine>,
    change: usize,
    released: Arc<std::sync::atomic::AtomicUsize>,
}

fn object_options() -> CompileOptions {
    use code_forge::backend::object::{Architecture, BinaryFormat, Endianness, TargetConfig};
    CompileOptions::off().with_object_target(Some(Arc::new(
        TargetConfig::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little).unwrap(),
    )))
}

struct ResponseOwner(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for ResponseOwner {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ErasedCompiler for ChangedResponse {
    fn name(&self) -> &str {
        "external_static_backend"
    }
    fn isa(&self) -> &str {
        self.compiler.isa()
    }
    fn compile(
        &self,
        request: &FunctionRequest<'_>,
    ) -> Result<CompiledArtifact, code_forge::ir::IrError> {
        // 整份响应内部一致仍不足够：提供者必须遵守调用方捕获的对象目标。
        let altered = request.options.clone().with_object_target(None);
        let request = if self.change == 6 {
            FunctionRequest {
                options: &altered,
                ..*request
            }
        } else {
            FunctionRequest { ..*request }
        };
        let mut artifact = self.compiler.compile(&request)?;
        let target = artifact.function.target.clone();
        let mut layout = target.data_layout().clone();
        let mut triple = target.triple().cloned();
        let mut features = target.features().clone();
        match self.change {
            0 => triple = Some(TargetTriple::parse("external-vendor-other-abi")),
            1 => {
                layout.integer_alignments.insert(64, 16);
            }
            2 => {
                features =
                    code_forge::backend::TargetFeatures::from_names(["external-extension"]).unwrap()
            }
            3 => artifact.signature.source.returns.clear(),
            4 => artifact.signature.entry_plan.variadic = true,
            5 => artifact.object_link = Arc::new(Default::default()),
            6 => {}
            _ => unreachable!(),
        }
        if self.change < 3 {
            let changed = Arc::new(
                code_forge::backend::TargetSpec::new(
                    target.isa().into(),
                    triple,
                    layout,
                    target.int_widths().to_vec(),
                    features,
                )?
                .with_object_target(target.object_target().cloned())?,
            );
            artifact.function.target = changed.clone();
            artifact.signature.target = changed;
        }
        artifact
            .execution
            .retain(Arc::new(ResponseOwner(self.released.clone())));
        Ok(artifact)
    }
}

#[test]
fn static_responses_obey_the_complete_request_and_release_rejected_resources() {
    let source =
        code_forge::ir::text::parse_module("define win64 i32 @answer() { entry: ret i32 42 }")
            .unwrap();
    let released = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for change in 0..7 {
        let compilation = Compilation::capture(
            Arc::new(ChangedResponse {
                compiler: MachineCompiler::new(Arc::new(x86::TargetMachine::new())),
                change,
                released: released.clone(),
            }),
            "x86_64-pc-windows-msvc",
            Default::default(),
        )
        .unwrap();
        let error = compilation
            .compile_artifact(source.get_function(FuncRef::new(0)), &object_options())
            .unwrap_err();
        let expected = match change {
            0..=2 | 6 => "compiled target differs from requested target",
            3 => "compiled signature differs from requested source contract",
            4 => "signature variadic flags disagree",
            5 => "compiled object link contract differs from requested contract",
            _ => unreachable!(),
        };
        assert!(
            error.to_string().contains(expected),
            "change={change}: {error}"
        );
        assert_eq!(
            released.load(std::sync::atomic::Ordering::SeqCst),
            change + 1
        );
    }
}
