//! Selected-tab access. Unprojected workbook-wide operations require full access.
use crate::{
    error::{ApiError, ApiResult},
    perms::SheetAccess,
};
use calc_engine::{CellPos, Workbook};
use serde_json::Value;

pub fn guard(access: &SheetAccess, path: &[&str], method: &axum::http::Method) -> ApiResult<()> {
    if access.tab_ids.is_none() {
        return Ok(());
    }
    let read = *method == axum::http::Method::GET;
    // Keep this allowlist closed as new workbook-wide capabilities are introduced.
    let allowed = match path {
        [] => read,
        ["tabs"] | ["download"] | ["events"] | ["functions"] => read,
        ["tabs", _, "cells"] | ["tabs", _, "cells", _] => read,
        ["edits"] | ["presence"] | ["events", "pass"] => *method == axum::http::Method::POST,
        ["comments"] => read || *method == axum::http::Method::POST,
        ["visits"] => *method == axum::http::Method::POST,
        _ => false,
    };
    if allowed {
        Ok(())
    } else {
        access.require_all_tabs()
    }
}

/// Only edits confined to an existing tab can be made through a limited grant.
/// Stages are subsequently built against the projection, so fills cannot copy concealed formulas.
pub fn validate_edits(raw: &Value, wb: &Workbook, ids: &[u32]) -> ApiResult<()> {
    let denied = || {
        ApiError::not_allowed(
            "This edit needs access to the whole workbook.",
            "Edit cells in the shared tabs, or ask the owner for access to all tabs.",
        )
    };
    let Some(edits) = raw.get("edits").and_then(Value::as_array) else {
        return Err(denied());
    };
    for edit in edits {
        match edit["type"].as_str().unwrap_or("") {
            "set" | "values" | "style" | "clear" | "insert_rows" | "insert_cols"
            | "delete_rows" | "delete_cols" | "move_rows" | "move_cols" | "sort" | "fill"
            | "tab_props" | "col_width" | "row_height" | "hide_rows" | "show_rows"
            | "hide_cols" | "show_cols" | "merge" | "unmerge" | "format_rule"
            | "delete_format_rule" => {}
            _ => return Err(denied()),
        }
        let tab = crate::code::tab_id(wb, &edit["tab"])?;
        if !ids.contains(&tab) {
            return Err(ApiError::not_found("This tab"));
        }
        // Literal-value edits never evaluate strings.
        if edit["type"] != "values" {
            validate_formulas(edit, wb, ids)?;
        }
        if edit["type"] == "format_rule" && edit["rule"]["condition"] == "formula" {
            let text = edit["rule"]["value"].as_str().unwrap_or("");
            if !wb.formula_visible(text, CellPos::new(0, 0), ids) {
                return Err(denied());
            }
        }
    }
    Ok(())
}
fn validate_formulas(value: &Value, wb: &Workbook, ids: &[u32]) -> ApiResult<()> {
    match value {
        Value::String(s) => {
            if let calc_engine::input::Entry::Formula(formula) = calc_engine::input::parse_entry(s)
                && !wb.formula_visible(&formula, CellPos::new(0, 0), ids)
            {
                return Err(ApiError::not_allowed(
                    "This formula cannot be used with selected-tab access.",
                    "Use direct references within the shared tabs, or ask the owner to add this formula.",
                ));
            }
        }
        Value::Array(a) => {
            for v in a {
                validate_formulas(v, wb, ids)?;
            }
        }
        Value::Object(o) => {
            for v in o.values() {
                validate_formulas(v, wb, ids)?;
            }
        }
        _ => {}
    }
    Ok(())
}
