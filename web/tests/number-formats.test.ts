import test from "node:test";
import assert from "node:assert/strict";
import { adjustDecimals, currencyFormat, NUMBER_FORMATS, presetOf } from "../lib/sheet/number-formats";

test("Indian presets and currency use lakh/crore grouping at every decimal precision", () => {
  assert.equal(NUMBER_FORMATS.find(preset => preset.id === "indian")?.code, "[$-en-IN]#,##,##0.00");
  assert.equal(presetOf("₹#,##0.00")?.id, "rupee");
  assert.equal(currencyFormat("INR", 2, "symbol"), '[$-en-IN]"₹"#,##,##0.00');
  assert.equal(currencyFormat("INR", 0, "code"), '[$-en-IN]"INR" #,##,##0');
  const accounting = currencyFormat("INR", 2, "symbol", true);
  assert.equal(accounting, '[$-en-IN]"₹"#,##,##0.00;[$-en-IN]("₹"#,##,##0.00);[$-en-IN]"₹""–"');
  assert.equal(adjustDecimals(accounting, -1), '[$-en-IN]"₹"#,##,##0.0;[$-en-IN]("₹"#,##,##0.0);[$-en-IN]"₹""–"');
  assert.equal(adjustDecimals("[$-en-IN]#,##,##0", 1), "[$-en-IN]#,##,##0.0");
  assert.equal(currencyFormat("USD", 2, "symbol"), '"$"#,##0.00');
});
