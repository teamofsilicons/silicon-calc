//! Inserting and deleting rows and columns: every formula is rewritten exactly once.

use calc_engine::{
    Op, Workbook,
    ops::{Actor, CellWrite, OpError},
};

const ME: Actor<'static> = Actor {
    account: "00000000-0000-0000-0000-000000000001",
    at: 1_798_000_000,
};

fn apply(wb: &mut Workbook, op: Result<Op, OpError>) {
    wb.apply(&op.unwrap(), &ME).unwrap();
}

/// A workbook with these formulas, written one after the other in this order.
fn with(cells: &[(u32, u32, &str)]) -> Workbook {
    let mut wb = Workbook::new();
    for (row, col, input) in cells {
        let write = CellWrite {
            input: Some((*input).to_owned()),
            ..Default::default()
        };
        let op = wb.prepare_writes(1, vec![(*row, *col, write)]);
        apply(&mut wb, op);
    }
    wb
}

#[test]
fn neighbours_that_read_the_same_cell_keep_reading_it() {
    // Seen from their own rows, B3's formula after the insertion looks like B2's before it.
    for order in [[2, 1], [1, 2]] {
        let mut wb = with(&[(6, 0, "42"), (order[0], 1, "=A7"), (order[1], 1, "=A7")]);
        let op = wb.prepare_insert(1, true, 4, 1);
        apply(&mut wb, op);
        for row in order {
            assert_eq!(wb.formula_text(1, row, 1).as_deref(), Some("A8"));
        }
        let op = wb.prepare_delete(1, true, 4, 1);
        apply(&mut wb, op);
        for row in order {
            assert_eq!(wb.formula_text(1, row, 1).as_deref(), Some("A7"));
        }
    }
}

#[test]
fn the_same_across_columns() {
    let mut wb = with(&[(0, 6, "42"), (1, 2, "=G1"), (1, 1, "=G1"), (1, 0, "=G1")]);
    let op = wb.prepare_insert(1, false, 4, 1);
    apply(&mut wb, op);
    for col in 0..3 {
        assert_eq!(wb.formula_text(1, 1, col).as_deref(), Some("H1"));
    }
}
