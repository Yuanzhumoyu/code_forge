// 发行清单是唯一目标机来源；契约检查与真实调用分别形成验收矩阵。
include!(concat!(env!("OUT_DIR"), "/machine_contracts.rs"));

macro_rules! contract_test {
    ($prefix:literal, $name:ident, $check:ident) => {
        #[test]
        fn $name() {
            // 需要完整遍历的契约才实例化全部机器；目录本身只提供注册名和构造器。
            macro_rules! check_machine {
                ($name_in_catalog:literal, $factory:path) => {
                    ($name_in_catalog, $check($factory()))
                };
            }
            let results = machine_catalog!(check_machine);
            assert!(!results.is_empty(), "发行清单必须包含可检查的目标机");
            let checked = results
                .iter()
                .map(|(name, _)| forge_test_model::CaseResult {
                    name: (*name).into(),
                    outcome: forge_test_model::Outcome::Checked,
                })
                .collect();
            println!(
                "{}",
                forge_test_model::MatrixReport::new(
                    concat!($prefix, "-", stringify!($name)),
                    checked
                )
                .unwrap()
                .event_line()
                .unwrap()
            );
            // 无宿主能力的产物只报 Checked，不能由外层测试成功推定机器执行。
            let executed: Vec<_> = results
                .into_iter()
                .filter(|(_, native)| *native)
                .map(|(name, _)| forge_test_model::CaseResult {
                    name: name.into(),
                    outcome: forge_test_model::Outcome::Executed,
                })
                .collect();
            if !executed.is_empty() {
                println!(
                    "{}",
                    forge_test_model::MatrixReport::new(
                        concat!($prefix, "-native-", stringify!($name)),
                        executed,
                    )
                    .unwrap()
                    .event_line()
                    .unwrap()
                );
            }
        }
    };
}
