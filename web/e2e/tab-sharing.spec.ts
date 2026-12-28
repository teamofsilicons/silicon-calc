import { expect, test } from "@playwright/test";
import { accountsSession, runAccounts, sameOrigin, signIn } from "./support";

test("sharing selects tabs, keeps dependencies current, and explains exported values", async ({ browser }) => {
  const owner = await accountsSession(browser, "carbon", { reducedMotion: "reduce" });
  const reader = await accountsSession(browser, "friend", { reducedMotion: "reduce" });
  const page = await owner.newPage();
  const recipient = await reader.newPage();
  try {
    await signIn(page, runAccounts().carbon.email);
    await signIn(recipient, runAccounts().friend.email);
    const me = await (await recipient.request.get("/auth/session")).json();
    await page.getByRole("button", { name: "New sheet", exact: true }).click();
    await expect(page.getByTestId("grid")).toBeVisible();
    const sheet = new URL(page.url()).pathname.split("/")[2]!;
    const base = `/api/v1/sheets/${sheet}`;
    expect((await page.request.post(`${base}/edits`, { headers: sameOrigin(), data: { edits: [
      { type: "rename_tab", tab: 1, name: "Overview" },
      { type: "add_tab", name: "Private costs" },
      { type: "add_tab", name: "Forecast" },
      { type: "set", tab: 2, at: "A1", rows: [["40"]] },
      { type: "set", tab: 1, at: "A1", rows: [["='Private costs'!A1+2"]] },
    ] } })).ok()).toBe(true);
    await page.reload();
    await page.getByRole("button", { name: "Share", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.getByRole("combobox", { name: "Tabs to share", exact: true })).toContainText("All tabs, including future tabs");
    await expect(dialog.getByRole("combobox", { name: "Public link tabs", exact: true })).toContainText("All tabs, including future tabs");
    await dialog.getByRole("combobox", { name: "Ids or emails" }).fill(me.account.id);
    await dialog.getByRole("combobox", { name: "Tabs to share", exact: true }).click();
    await page.getByRole("option", { name: "Selected tabs", exact: true }).click();
    await dialog.getByRole("group", { name: "Tabs to share", exact: true }).getByRole("checkbox", { name: "Forecast", exact: true }).click();
    await dialog.getByRole("button", { name: "Invite", exact: true }).click();
    await expect(dialog.getByRole("combobox", { name: `Access for ${me.account.id}`, exact: true })).toBeVisible();
    await page.screenshot({ path: test.info().outputPath("selected-tab-sharing.png"), animations: "disabled" });
    const sharing = await (await page.request.get(`${base}/sharing`)).json();
    expect(sharing.members.find((m: { account: { id: string } }) => m.account.id === me.account.id).tab_ids).toEqual([1, 3]);
    await recipient.goto(`/s/${sheet}`);
    await expect(recipient.getByRole("tab", { name: "Overview", exact: true })).toBeVisible();
    await expect(recipient.getByRole("tab", { name: "Forecast", exact: true })).toBeVisible();
    await expect(recipient.getByRole("tab", { name: "Private costs", exact: true })).toHaveCount(0);
    await expect(recipient.getByTestId("formula-input")).toHaveValue("42");
    expect((await recipient.request.get(`${base}/tabs/2/cells`)).status()).toBe(404);
    await recipient.getByRole("button", { name: "Sheet actions", exact: true }).click();
    await recipient.getByRole("menuitem", { name: "Download", exact: true }).hover();
    await expect(recipient.getByText("Formulas with sources not shared with you export as their latest calculated values.", { exact: true })).toBeVisible();
    await recipient.screenshot({ path: test.info().outputPath("scoped-export-notice.png"), animations: "disabled" });
    const downloadEvent = recipient.waitForEvent("download");
    await recipient.getByRole("menuitem", { name: "Microsoft Excel (.xlsx)", exact: true }).click();
    expect(await (await downloadEvent).failure()).toBeNull();
    expect((await page.request.post(`${base}/edits`, { headers: sameOrigin(), data: { edits: [{ type: "set", tab: 2, at: "A1", rows: [["50"]] }] } })).ok()).toBe(true);
    await expect(recipient.getByTestId("formula-input")).toHaveValue("52");
    // Existing recipients can be narrowed without changing their role; their open view refreshes.
    const scope = dialog.getByRole("group", { name: `Tabs for ${me.account.id}`, exact: true });
    await scope.getByRole("checkbox", { name: "Forecast", exact: true }).click();
    await dialog.getByRole("button", { name: "Save tabs", exact: true }).click();
    await expect(recipient.getByRole("tab", { name: "Forecast", exact: true })).toHaveCount(0);
    await expect(recipient.getByRole("tab", { name: "Overview", exact: true })).toBeVisible();
    // Public links have their own selection, including on a phone-sized screen.
    await page.setViewportSize({ width: 390, height: 844 });
    const publicScope = dialog.getByRole("group", { name: "Public link tabs", exact: true });
    await publicScope.getByRole("combobox", { name: "Public link tabs", exact: true }).click();
    await page.getByRole("option", { name: "Selected tabs", exact: true }).click();
    await publicScope.getByRole("checkbox", { name: "Forecast", exact: true }).click();
    await publicScope.getByRole("checkbox", { name: "Overview", exact: true }).click();
    await dialog.getByRole("button", { name: "Save tabs", exact: true }).click();
    await dialog.getByRole("combobox", { name: "Link access", exact: true }).click();
    await page.getByRole("option", { name: "Anyone can view", exact: true }).click();
    await expect.poll(async () => (await (await page.request.get(`${base}/sharing`)).json()).public).toMatchObject({ enabled: true, tab_ids: [3] });
    await expect(dialog.getByRole("combobox", { name: "Link access", exact: true })).toContainText("Anyone can view");
    await expect.poll(() => dialog.evaluate(node => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(1);
    await page.screenshot({ path: test.info().outputPath("phone-tab-sharing.png"), animations: "disabled" });
    const publicReader = await browser.newContext();
    try {
      const publicPage = await publicReader.newPage();
      await publicPage.goto(`${new URL(page.url()).origin}/s/${sheet}`);
      await expect(publicPage.getByRole("tab", { name: "Forecast", exact: true })).toBeVisible();
      await expect(publicPage.getByRole("tab")).toHaveCount(1);
      await publicPage.getByRole("button", { name: "Sheet actions", exact: true }).click();
      await publicPage.getByRole("menuitem", { name: "Download", exact: true }).hover();
      const publicDownload = publicPage.waitForEvent("download");
      await publicPage.getByRole("menuitem", { name: "Microsoft Excel (.xlsx)", exact: true }).click();
      expect(await (await publicDownload).failure()).toBeNull();
    } finally { await publicReader.close(); }
  } finally { await owner.close(); await reader.close(); }
});
