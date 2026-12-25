use calc_engine::{
    Op, Value, Workbook,
    formats::{self, ExportOptions, Format, ImportOptions},
    model::DefinedName,
    ops::{Actor, CellWrite},
};
const ACTOR: Actor<'static> = Actor {
    account: "c:test",
    at: 1_800_000_000,
};
fn set(w: &mut Workbook, tab: u32, row: u32, col: u32, input: &str) {
    let op = w
        .prepare_writes(
            tab,
            vec![(
                row,
                col,
                CellWrite {
                    input: Some(input.into()),
                    ..Default::default()
                },
            )],
        )
        .unwrap();
    w.apply(&op, &ACTOR).unwrap();
}
#[test]
fn scoped_workbooks_preserve_values_and_safe_formulas_without_private_sources() {
    let mut wb = Workbook::new();
    let secret = wb.add_tab("Private Payroll", None);
    let visible = wb.add_tab("Summary", None);
    set(&mut wb, secret, 0, 0, "40");
    set(&mut wb, secret, 1, 0, "2");
    set(&mut wb, 1, 0, 0, "='Private Payroll'!A1+2");
    set(&mut wb, 1, 0, 1, "=SUM('Private Payroll'!A1:A2)");
    set(&mut wb, 1, 0, 2, "=A1+B1");
    set(&mut wb, 1, 0, 3, "='Private Payroll'!A1:A2");
    set(&mut wb, visible, 0, 0, "='Tab 1'!C1");
    wb.apply(
        &Op::SetNames {
            names: vec![DefinedName {
                name: "PrivateSalary".into(),
                text: "'Private Payroll'!A1".into(),
                tab: None,
            }],
        },
        &ACTOR,
    )
    .unwrap();
    set(&mut wb, 1, 0, 5, "=PrivateSalary");
    set(&mut wb, 1, 0, 6, "=INDIRECT(\"'Private Payroll'!A1\")");
    let projected = wb.project_tabs(&[1, visible]);
    assert_eq!(projected.tabs.len(), 2);
    assert!(projected.tab(secret).is_none());
    assert!(projected.names.is_empty());
    assert_eq!(projected.tab(1).unwrap().value_at(0, 0), Value::Number(42.));
    assert_eq!(projected.tab(1).unwrap().value_at(0, 1), Value::Number(42.));
    assert_eq!(projected.tab(1).unwrap().value_at(0, 2), Value::Number(84.));
    assert_eq!(projected.tab(1).unwrap().value_at(1, 3), Value::Number(2.));
    for col in [0, 1, 3, 5, 6] {
        assert!(projected.formula_text(1, 0, col).is_none());
    }
    assert_eq!(projected.formula_text(1, 0, 2).as_deref(), Some("A1+B1"));
    assert!(projected.formula_text(visible, 0, 0).is_some());
    for format in [Format::Xlsx, Format::Json] {
        let bytes = formats::export(&projected, format, &ExportOptions::default()).unwrap();
        if format == Format::Xlsx || format == Format::Ods {
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).unwrap();
                let mut text = String::new();
                use std::io::Read;
                if entry.read_to_string(&mut text).is_ok() {
                    assert!(!text.contains("Private Payroll"), "{}", entry.name());
                    assert!(!text.contains("PrivateSalary"));
                }
            }
        }
        let imported = formats::import(format, &bytes, &ImportOptions::default()).unwrap();
        let mut restored = Workbook::empty();
        restored
            .apply(&imported.plan(&restored, None).op, &ACTOR)
            .unwrap();
        assert_eq!(restored.tabs.len(), 2);
        assert_eq!(restored.tabs[0].value_at(0, 0), Value::Number(42.));
        assert_eq!(restored.tabs[0].value_at(0, 2), Value::Number(84.));
    }
    set(&mut wb, secret, 0, 0, "50");
    assert_eq!(
        wb.project_tabs(&[1]).tab(1).unwrap().value_at(0, 0),
        Value::Number(52.)
    );
    assert!(
        wb.formula_text(1, 0, 0)
            .unwrap()
            .contains("Private Payroll")
    );
}
