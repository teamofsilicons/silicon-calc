//! Recalculating: lookups through an index give what reading everything gives, and circles end.

use calc_engine::{
    Value, Workbook,
    ops::{Actor, CellWrite},
    value::ErrorKind,
    workbook::evaluate_detached,
};

const ME: Actor<'static> = Actor {
    account: "00000000-0000-0000-0000-000000000001",
    at: 1_798_000_000,
};

fn write(wb: &mut Workbook, cells: Vec<(u32, u32, String)>) {
    let writes = cells
        .into_iter()
        .map(|(r, c, input)| {
            let write = CellWrite {
                input: Some(input),
                ..Default::default()
            };
            (r, c, write)
        })
        .collect();
    let op = wb.prepare_writes(1, writes).unwrap();
    wb.apply(&op, &ME).unwrap();
}

/// Random enough, and the same in every run.
fn random(seed: &mut u64, below: u64) -> u64 {
    *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (*seed >> 33) % below
}

fn some_value(seed: &mut u64) -> String {
    let texts = [
        "apple", "Apple", "PEAR", "pear", "a*", "'5", "TRUE", "", "=1/0", "=-0", "İ", "=2+3",
    ];
    match random(seed, 3) {
        0 => texts[random(seed, texts.len() as u64) as usize].to_owned(),
        _ => random(seed, 9).to_string(),
    }
}

#[test]
fn indexed_lookups_give_what_reading_everything_gives() {
    const ROWS: u32 = 40;
    let formulas = [
        "VLOOKUP(A#,B$1:D$40,3,FALSE)",
        "MATCH(A#,C$1:C$40,0)",
        "MATCH(A#,$B$3:$D$3,0)",
        "XLOOKUP(A#,B$1:B$40,C$1:C$40,\"none\")",
        "XLOOKUP(A#,B$1:B$40,C$1:C$40,\"none\",-1,-1)",
        "XMATCH(A#,D$1:D$40,1)",
        "XMATCH(A#,D$1:D$40,2,-1)",
        "SUMIF(B$1:B$40,A#,C$1:C$40)",
        "COUNTIF(B:B,A#)",
        "AVERAGEIF(B$1:B$40,\"=\"&A#,D$1:D$40)",
        "SUMIFS(D$1:D$40,B$1:B$40,A#,C$1:C$40,\">2\")",
        "COUNTIFS(C$1:C$40,\"<>3\",B$1:B$40,A#)",
        "MAXIFS(C$1:C$40,B$1:B$40,A#)",
        "HLOOKUP(A#,$A$1:$T$5,3,FALSE)",
    ];
    let mut seed = 7;
    for _ in 0..12 {
        let mut wb = Workbook::new();
        let mut cells = Vec::new();
        for r in 0..ROWS {
            cells.extend((0..4).map(|c| (r, c, some_value(&mut seed))));
            for (i, f) in formulas.iter().enumerate() {
                let f = format!("={}", f.replace('#', &(r + 1).to_string()));
                cells.push((r + 5, 25 + i as u32, f));
            }
        }
        write(&mut wb, cells);
        for _ in 0..12 {
            let (row, col) = (random(&mut seed, 38) as u32, random(&mut seed, 4) as u32);
            let pasted = 1 + random(&mut seed, 3) as u32;
            let cells = (0..pasted)
                .map(|i| (row + i, col, some_value(&mut seed)))
                .collect();
            write(&mut wb, cells);
            for r in 5..ROWS + 5 {
                for c in 25..25 + formulas.len() as u32 {
                    let text = wb.formula_text(1, r, c).unwrap();
                    // Outside a recalculation there is no index.
                    let plain = match evaluate_detached(&wb, 1, r, c, &text).unwrap() {
                        Value::Empty => Value::Number(0.0), // what a cell shows for it
                        found => found,
                    };
                    assert_eq!(wb.tabs[0].value_at(r, c), plain, "{text}");
                }
            }
        }
    }
}

#[test]
fn a_spill_that_changes_what_it_reads_ends_as_a_circle() {
    let mut wb = Workbook::new();
    write(
        &mut wb,
        vec![(1, 1, "=A2+1".into()), (0, 0, "=B1:B3".into())],
    );
    assert_eq!(
        wb.tabs[0].value_at(0, 0),
        Value::Error(ErrorKind::Circ),
        "A1 spills into A2, B2 reads A2, and A1 reads B2"
    );
    write(&mut wb, vec![(1, 1, "5".into())]);
    assert_eq!(wb.tabs[0].value_at(1, 0), Value::Number(5.0));
}
