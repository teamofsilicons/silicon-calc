//! A read-only projection for a recipient of selected tabs. Calculation always uses the original workbook.
use crate::{
    CellPos, TabId, Workbook,
    formula::{ast::Expr, parse::parse_formula},
};

/// Expressions whose source can be disclosed without exposing a different tab or workbook-wide metadata.
/// Dynamic references, names and custom code cannot be proven local, so keep their calculated values instead.
pub fn expression_visible(expr: &Expr, allowed: &[TabId]) -> bool {
    let mut visible = true;
    expr.walk(&mut |e| match e {
        Expr::Cell(r) | Expr::Spill(r) => visible &= r.tab.is_none_or(|t| allowed.contains(&t)),
        Expr::Range(r) => visible &= r.tab.is_none_or(|t| allowed.contains(&t)),
        Expr::Name(_) | Expr::Error(crate::value::ErrorKind::Ref) => visible = false,
        Expr::Call(name, _) => {
            visible &= crate::formula::functions::is_known(name)
                && !matches!(
                    name.as_ref(),
                    "INDIRECT" | "FORMULATEXT" | "CELL" | "INFO" | "SHEET" | "SHEETS" | "JS"
                );
        }
        _ => {}
    });
    visible
}

impl Workbook {
    /// Does this formula stay within the recipient's tabs? Unknown references fail closed.
    pub fn formula_visible(&self, text: &str, at: CellPos, allowed: &[TabId]) -> bool {
        parse_formula(
            text.trim().trim_start_matches('='),
            at.row,
            at.col,
            &self.names(),
        )
        .is_ok_and(|expr| expression_visible(&expr, allowed))
    }

    /// Return only allowed tabs, materializing formulas that cannot safely be disclosed. Never recalculate the
    /// projection: the full workbook already calculated these values, including ranges, errors and spills.
    pub fn project_tabs(&self, allowed: &[TabId]) -> Self {
        let mut out = Self::empty();
        out.tabs = self
            .tabs
            .iter()
            .filter(|t| allowed.contains(&t.id))
            .cloned()
            .collect();
        out.next_tab_id = self.next_tab_id;
        out.styles = self.styles.clone();
        out.authors = self.authors.clone();
        out.settings = self.settings.clone();
        out.groups = self.groups.clone();
        out.charts = self.charts.clone();
        out.protections = self.protections.clone();
        out.reindex_tabs();
        out.names.clear();
        out.functions.clear();
        out.javascript = Default::default();
        out.charts.retain(|c| {
            allowed.contains(&c.tab) && self.formula_visible(&c.range, CellPos::new(0, 0), allowed)
        });
        out.protections.retain(|p| allowed.contains(&p.tab));
        for tab in &mut out.tabs {
            tab.code = None;
            tab.format_rules.retain(|rule| match &rule.kind {
                crate::conditional::Kind::Condition {
                    condition, value, ..
                } if condition == "formula" => {
                    self.formula_visible(value, CellPos::new(0, 0), allowed)
                }
                _ => true,
            });
            for (row, col) in tab.occupied() {
                let cell = tab.cell_by_id(row, col);
                if cell.formula.is_some_and(|id| {
                    self.groups
                        .get(id)
                        .is_none_or(|g| !expression_visible(&g.expr, allowed))
                }) {
                    tab.set_formula_by_id(row, col, None);
                }
            }
        }
        out
    }
}
