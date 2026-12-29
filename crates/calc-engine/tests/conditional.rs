use calc_engine::{
    Op, Rect, Value, Workbook,
    conditional::{Kind, Paint, Rule},
    formats::{self, ExportOptions, Format, ImportOptions},
    ops::{Actor, CellWrite, TabProps},
};
const ACTOR: Actor<'_> = Actor {
    account: "owner",
    at: 1_800_000_000,
};
fn set(w: &mut Workbook, r: u32, c: u32, text: &str) {
    let op = w
        .prepare_writes(
            1,
            vec![(
                r,
                c,
                CellWrite {
                    input: Some(text.into()),
                    ..Default::default()
                },
            )],
        )
        .unwrap();
    w.apply(&op, &ACTOR).unwrap();
}
fn add(w: &mut Workbook, id: &str, range: Rect, kind: Kind) {
    let area = w.tab_mut(1).unwrap().id_rect(&range);
    let mut rules = w.tab(1).unwrap().format_rules.clone();
    rules.push(Rule {
        id: id.into(),
        area,
        kind,
    });
    w.apply(
        &Op::TabProps {
            tab: 1,
            props: TabProps {
                format_rules: Some(rules),
                ..Default::default()
            },
        },
        &ACTOR,
    )
    .unwrap();
}
fn fill(w: &Workbook, r: u32, c: u32) -> Option<String> {
    w.displayed_style(w.tab(1).unwrap(), r, c).fill
}
#[test]
fn conditions_react_to_values_and_relative_formulas() {
    let mut w = Workbook::new();
    set(&mut w, 0, 0, "1");
    set(&mut w, 1, 0, "20");
    add(
        &mut w,
        "numeric",
        Rect::new(0, 0, 1, 0),
        Kind::Condition {
            condition: "greater".into(),
            value: "10".into(),
            second: String::new(),
            paint: Paint {
                fill: Some("#E8EFE9".into()),
                ..Default::default()
            },
        },
    );
    assert_eq!(fill(&w, 0, 0), None);
    assert_eq!(fill(&w, 1, 0).as_deref(), Some("#E8EFE9"));
    set(&mut w, 0, 0, "30");
    assert_eq!(fill(&w, 0, 0).as_deref(), Some("#E8EFE9"));
    add(
        &mut w,
        "formula",
        Rect::new(0, 1, 1, 1),
        Kind::Condition {
            condition: "formula".into(),
            value: "=$A1>25".into(),
            second: String::new(),
            paint: Paint {
                fill: Some("#FFEEDD".into()),
                ..Default::default()
            },
        },
    );
    assert_eq!(fill(&w, 0, 1).as_deref(), Some("#FFEEDD"));
    assert_eq!(fill(&w, 1, 1), None);
}
#[test]
fn alternating_colours_expand_with_rows_and_scale_cache_invalidates() {
    let mut w = Workbook::new();
    add(
        &mut w,
        "band",
        Rect::new(0, 0, 3, 0),
        Kind::Alternating {
            first: "#FFFFFF".into(),
            second: "#EEEEEE".into(),
            header: Some("#CCCCCC".into()),
            footer: None,
        },
    );
    assert_eq!(fill(&w, 0, 0).as_deref(), Some("#CCCCCC"));
    assert_eq!(fill(&w, 2, 0).as_deref(), Some("#EEEEEE"));
    let t = w.tab(1).unwrap();
    let op = Op::InsertRows {
        tab: 1,
        before: t.rows.id_at(2),
        ids: vec![t.rows.next_id()],
    };
    w.apply(&op, &ACTOR).unwrap();
    assert_eq!(fill(&w, 4, 0).as_deref(), Some("#EEEEEE"));
    set(&mut w, 0, 1, "0");
    set(&mut w, 1, 1, "50");
    set(&mut w, 2, 1, "100");
    add(
        &mut w,
        "scale",
        Rect::new(0, 1, 2, 1),
        Kind::Scale {
            low: "#000000".into(),
            high: "#FFFFFF".into(),
            middle: None,
        },
    );
    assert_eq!(fill(&w, 1, 1).as_deref(), Some("#808080"));
    set(&mut w, 2, 1, "200");
    assert_eq!(fill(&w, 1, 1).as_deref(), Some("#404040"));
    let bytes = formats::export(&w, Format::Xlsx, &ExportOptions::default()).unwrap();
    let imported = formats::import(Format::Xlsx, &bytes, &ImportOptions::default()).unwrap();
    let mut back = Workbook::empty();
    back.apply(&imported.plan(&back, None).op, &ACTOR).unwrap();
    assert_eq!(fill(&back, 4, 0), fill(&w, 4, 0));
    assert_eq!(fill(&back, 1, 1), fill(&w, 1, 1));
    assert_eq!(back.tab(1).unwrap().value_at(2, 1), Value::Number(200.0));
}

/// Random edits: whatever changes its look without being named as changed must be in a tab that is reloaded.
#[test]
fn a_tab_is_reloaded_only_when_a_rule_colours_cells_that_did_not_change() {
    let paint = || Paint {
        fill: Some("#FFEEDD".into()),
        ..Default::default()
    };
    let condition = |condition: &str, value: &str| Kind::Condition {
        condition: condition.into(),
        value: value.into(),
        second: String::new(),
        paint: paint(),
    };
    let scale = || Kind::Scale {
        low: "#000000".into(),
        high: "#FFFFFF".into(),
        middle: None,
    };
    let rules: [(Rect, Kind); 7] = [
        (Rect::new(0, 0, 9, 0), condition("greater", "5")),
        (Rect::new(0, 1, 9, 1), scale()),
        (Rect::new(0, 2, 9, 2), condition("formula", "=$A1>5")),
        (Rect::new(2, 3, 9, 3), condition("formula", "=A1>D3")),
        (
            Rect::new(0, 4, 9, 4),
            condition("formula", "=SUM(A$1:A1)>20"),
        ),
        (
            Rect::new(0, 5, 9, 5),
            condition("formula", "=COUNTIF(F:F,F1)>1"),
        ),
        (Rect::new(0, 6, 9, 6), condition("formula", "=E1>limit")),
    ];
    let mut seed = 11u64;
    let mut random = |below: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        ((seed >> 33) % below) as u32
    };
    let (mut reloads, mut quiet) = (0, 0);
    for (area, kind) in rules {
        let mut w = Workbook::new();
        for r in 0..10 {
            for c in 0..7 {
                let text = random(12).to_string();
                set(&mut w, r, c, &text);
            }
        }
        set(&mut w, 3, 4, "=A2+A3");
        set(&mut w, 4, 1, "=E4*2");
        w.names.push(calc_engine::model::DefinedName {
            name: "limit".into(),
            text: "=$H$1".into(),
            tab: None,
        });
        add(&mut w, "rule", area, kind);
        for _ in 0..60 {
            let look = |w: &Workbook| {
                (0..12)
                    .flat_map(|r| (0..9).map(move |c| (r, c)))
                    .map(|(r, c)| ((r, c), fill(w, r, c)))
                    .collect::<Vec<_>>()
            };
            let before = look(&w);
            let (r, c, text) = (random(12), random(9), random(12).to_string());
            let op = w
                .prepare_writes(
                    1,
                    vec![(
                        r,
                        c,
                        CellWrite {
                            input: Some(text),
                            ..Default::default()
                        },
                    )],
                )
                .unwrap();
            let done = w.apply(&op, &ACTOR).unwrap();
            let reload = done.changes.tabs_reload.contains(&1);
            if reload {
                reloads += 1;
                continue;
            }
            quiet += 1;
            for ((at, old), (_, new)) in before.into_iter().zip(look(&w)) {
                let named = at == (r, c) || done.recalc.cells.contains(&(1, at.0, at.1));
                assert!(
                    old == new || named,
                    "{at:?} looks different after a change of {:?}",
                    (r, c)
                );
            }
        }
    }
    assert!(
        reloads > 60 && quiet > 150,
        "{reloads} reloads, {quiet} without"
    );
}
