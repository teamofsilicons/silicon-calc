//! The service's own program reads Parquet, started again inside the box for file converters.
use calc_engine::{
    Value,
    formats::{Format, ImportOptions},
};
use calc_runner::{READ_PARQUET, Runner, RunnerConfig, SandboxMode};

#[test]
fn the_service_opens_parquet_with_its_own_program() {
    let rows = 50_000;
    let csv: String = (0..rows).map(|n| format!("item {n},{n}.25\n")).collect();
    let csv = format!("name,price\n{csv}");
    let setting = std::env::var("CALC_CODE_SANDBOX").unwrap_or_default();
    let mode = SandboxMode::parse(&setting).unwrap();
    let mut cfg = RunnerConfig::new("python3", mode);
    cfg.parquet = vec![env!("CARGO_BIN_EXE_calc-api").into(), READ_PARQUET.into()];
    let runner = Runner::new(cfg);
    let options = ImportOptions::default();
    let table = runner
        .import_file(Format::Csv, csv.as_bytes(), &options)
        .unwrap();
    let mut wb = calc_engine::Workbook::empty();
    let owner = calc_engine::ops::Actor {
        account: "test",
        at: 1,
    };
    wb.apply(&table.plan(&wb, None).op, &owner).unwrap();
    let file = runner
        .export_file(&wb, Format::Parquet, &Default::default())
        .unwrap();
    let started = std::time::Instant::now();
    let back = runner
        .import_file(Format::Parquet, &file, &options)
        .unwrap();
    println!("{rows} rows in {} ms", started.elapsed().as_millis());
    let columns = &back.tabs[0].1.columns;
    assert_eq!(columns[1].values.len(), rows + 1);
    assert_eq!(
        columns[0].values[rows],
        Value::text(format!("item {}", rows - 1))
    );
    assert_eq!(columns[1].values[rows], Value::Number(rows as f64 - 0.75));
}
