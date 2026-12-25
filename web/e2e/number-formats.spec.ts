import { expect, test, type Page } from "@playwright/test";
import { accountsSession, runAccounts, sameOrigin, signIn, watchErrors } from "./support";
import { audit } from "./audit";

async function select(page: Page, address: string) {
  await page.getByTestId("name-box").click();
  await page.getByTestId("name-box").fill(address);
  await page.getByTestId("name-box").press("Enter");
  await expect(page.getByTestId("name-box")).toHaveValue(address);
}
async function custom(page: Page) {
  await page.getByRole("button", { name: /^Number format / }).click();
  await page.getByRole("menuitem", { name: "Custom number format…", exact: true }).click();
}

for (const width of [1440, 390]) test(`Indian formats and personal custom formats work across sheets and reloads (${width}px)`, async ({ browser }) => {
  const context = await accountsSession(browser, "carbon", { bypassCSP: true, reducedMotion: "reduce", viewport: { width, height: 900 } });
  const page = await context.newPage();
  const errors = watchErrors(page);
  const sheetIds: string[] = [];
  let savedId: string | undefined;
  try {
    await signIn(page, runAccounts().carbon.email);
    const create = async (title: string) => {
      const response = await page.request.post("/api/v1/sheets", { headers: sameOrigin(), data: { title } });
      expect(response.ok()).toBeTruthy();
      const id = (await response.json()).id as string;
      sheetIds.push(id);
      const edits = await page.request.post(`/api/v1/sheets/${id}/edits`, { headers: sameOrigin(), data: { edits: [{ type: "set", tab: 1, at: "A1", rows: [["1234567.89"], ["-1234567.89"], ["99999.999"]] }] } });
      expect(edits.ok()).toBeTruthy();
      await page.goto(`/s/${id}`);
      await expect(page.getByTestId("grid")).toBeVisible();
      return id;
    };
    const shown = async (id: string, address: string) => (await (await page.request.get(`/api/v1/sheets/${id}/tabs/1/cells?range=${address}`)).json()).cells[0]?.t;
    const first = await create("Indian format verification");
    await select(page, "A1:A3");
    await page.getByRole("button", { name: /^Number format / }).click();
    await page.getByRole("menuitemradio", { name: /^Indian number / }).click();
    await expect.poll(() => shown(first, "A1")).toBe("12,34,567.89");
    await expect.poll(() => shown(first, "A2")).toBe("-12,34,567.89");
    await expect.poll(() => shown(first, "A3")).toBe("1,00,000.00");
    await select(page, "A1");
    await custom(page);
    const code = '[$-en-IN]"₹"#,##,##0.00;[Red]("₹"#,##,##0.00);"–"';
    await page.getByRole("textbox", { name: "Format", exact: true }).fill(code);
    await expect(page.getByRole("status").filter({ hasText: "₹12,34,567.89" })).toBeVisible();
    await page.getByRole("checkbox", { name: "Save for reuse across my sheets" }).check();
    const name = `Indian revenue ${Date.now()}`;
    await page.getByRole("textbox", { name: "Format name", exact: true }).fill(name);
    await audit(page, "saved custom number format");
    await page.screenshot({ path: `screens/custom-number-format-${width}.png` });
    await page.getByRole("button", { name: "Save and apply", exact: true }).click();
    await expect(page.getByRole("dialog")).toBeHidden();
    await expect.poll(() => shown(first, "A1")).toBe("₹12,34,567.89");
    const library = await (await page.request.get("/api/v1/me/formats")).json();
    savedId = library.formats.find((format: { name: string }) => format.name === name)?.id;
    expect(savedId).toBeTruthy();
    const second = await create("Reuse saved format verification");
    await page.reload();
    await expect(page.getByTestId("grid")).toBeVisible();
    await select(page, "A1:A2");
    await page.getByRole("button", { name: /^Number format / }).click();
    await page.getByRole("menuitemradio", { name, exact: true }).click();
    await expect.poll(() => shown(second, "A1")).toBe("₹12,34,567.89");
    await expect.poll(() => shown(second, "A2")).toBe("(₹12,34,567.89)");
    await custom(page);
    await page.getByRole("combobox", { name: "Saved format", exact: true }).click();
    await page.getByRole("option", { name, exact: true }).click();
    await page.getByRole("textbox", { name: "Format", exact: true }).fill("#,##,##0");
    await page.getByRole("button", { name: "Save format", exact: true }).click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expect.poll(async () => (await (await page.request.get("/api/v1/me/formats")).json()).formats.find((format: { id: string }) => format.id === savedId)?.code).toBe("#,##,##0");
    expect(await shown(second, "A1")).toBe("₹12,34,567.89");
    await page.getByRole("button", { name: "Delete saved format", exact: true }).click();
    await expect.poll(async () => (await (await page.request.get("/api/v1/me/formats")).json()).formats.some((format: { id: string }) => format.id === savedId)).toBe(false);
    await page.getByRole("button", { name: "Cancel", exact: true }).click();
    await page.reload();
    await expect(page.getByTestId("grid")).toBeVisible();
    expect(await shown(second, "A1")).toBe("₹12,34,567.89");
    expect(await shown(first, "A1")).toBe("₹12,34,567.89");
    expect(errors).toEqual([]);
  } finally {
    if (savedId) await page.request.delete(`/api/v1/me/formats/${savedId}`, { headers: sameOrigin() });
    for (const id of sheetIds) await page.request.delete(`/api/v1/sheets/${id}`, { headers: sameOrigin() });
    await context.close();
  }
});
