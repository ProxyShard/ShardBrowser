import { expect, test, type Page } from "@playwright/test";
import { openApp } from "./support/app";

// #182: the live view shows the browser's tabs, follows a tab the page opens,
// and recording writes tab changes down as steps.
type Mock = {
  __shardxMock: {
    emit: (e: string, p: unknown) => void;
    state: { automation: { name: string; blocks: { kind: string; label: string; params: Record<string, unknown> }[] }[] };
  };
  __TAURI_INTERNALS__: { invoke: (c: string, a: unknown) => Promise<unknown> };
};
const PROFILE = "a78a0eea"; // Amazon US seller
const steps = (page: Page, name: string) =>
  page.evaluate((name) => (window as unknown as Mock).__shardxMock.state.automation.find((p) => p.name === name)?.blocks ?? [], name);
/** The page in the browser opens a tab (a target=_blank link, window.open). */
const pageOpensTab = (page: Page, url: string) =>
  page.evaluate(
    ([profileId, url]) => (window as unknown as Mock).__TAURI_INTERNALS__.invoke("automation_tab_open", { profileId, url, opener: "tab-1" }),
    [PROFILE, url],
  );
/** One small frame, so a click on the view maps to a point on the page. */
const frame = (page: Page) =>
  page.evaluate((profile_id) => (window as unknown as Mock).__shardxMock.emit("automation:frame", {
    profile_id,
    data: "iVBORw0KGgoAAAANSUhEUgAAABAAAAAKCAIAAAAy3EnLAAAAEUlEQVR4nGNoIBEwjGoYmhoAv1XwATGE43sAAAAASUVORK5CYII=",
    width: 800, height: 500, offset_top: 0, page_scale: 1, scroll_x: 0, scroll_y: 0,
  }), PROFILE);

async function recordInNewProject(page: Page, name: string) {
  await openApp(page, { section: "automation" });
  await page.getByRole("button", { name: "New project", exact: true }).click();
  await expect(page.getByRole("textbox", { name: "Project name" })).toBeFocused();
  await page.keyboard.type(name);
  await expect(page.getByRole("textbox", { name: "Project name" })).toHaveValue(name);
  await page.getByRole("button", { name: "Open browser" }).click();
  await page.getByRole("combobox", { name: "Choose a profile…" }).click();
  await page.getByRole("option", { name: "Amazon US seller" }).click();
  await page.getByRole("button", { name: "Start", exact: true }).click();
  await page.getByRole("dialog", { name: "“Amazon US seller” is open without automation" })
    .getByRole("button", { name: "Restart" }).click();
  await page.getByRole("button", { name: "Record", exact: true }).click();
}

test("recording writes tab changes down, and a click that opens a tab follows it", async ({ page }) => {
  test.slow();
  await recordInNewProject(page, "Tabs flow");
  const strip = page.getByRole("toolbar", { name: "Tabs" });
  await expect(strip.getByRole("button", { name: "1. Example Domain" })).toHaveAttribute("aria-pressed", "true");
  await expect(strip.getByRole("button", { name: "Close tab" })).toBeDisabled();

  // A click on the page, then the tab it opened: the click follows it.
  await frame(page);
  await page.locator("canvas[tabindex='0']").click();
  await expect(page.locator("[data-step-card]")).toHaveCount(1);
  await pageOpensTab(page, "https://example.com/b");
  await expect(strip.getByRole("button", { name: /^2\./ })).toHaveAttribute("aria-pressed", "true");

  // A popup with no click before it: a step waits for it.
  await page.waitForTimeout(3200);
  await pageOpensTab(page, "https://example.com/popup");
  await expect(strip.getByRole("button", { name: /^3\./ })).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator("[data-step-card]")).toHaveCount(2);

  await strip.getByRole("button", { name: "1. Example Domain" }).click();
  await strip.getByRole("button", { name: "New tab", exact: true }).click();
  await expect(strip.getByRole("button", { name: /^4\./ })).toHaveAttribute("aria-pressed", "true");
  await strip.getByRole("button", { name: "Close tab" }).click();
  await expect(strip.getByRole("button", { name: /^4\./ })).toHaveCount(0);
  await expect(page.locator("[data-step-card]")).toHaveCount(5);

  await page.locator("[data-editor-save] button").click();
  await expect.poll(() => steps(page, "Tabs flow")).toHaveLength(5);
  const [click, wait, back, open, close] = await steps(page, "Tabs flow");
  expect(click).toMatchObject({ kind: "click", params: { newTab: "follow" } });
  expect(wait).toMatchObject({ kind: "tab.wait", label: "Wait for a new tab" });
  expect(back).toMatchObject({ kind: "tab.switch", label: "Switch to tab 1", params: { index: 1 } });
  expect(open).toMatchObject({ kind: "tab.open", label: "Open new tab" });
  expect(close).toMatchObject({ kind: "tab.close", label: "Close tab" });
});

test("Navigation offers the tab steps, and a click can switch to the tab it opens", async ({ page }) => {
  await openApp(page, { section: "automation", theme: "light" });
  await page.getByText("Pricing scrape 6h", { exact: true }).click();
  await page.getByRole("button", { name: "Add step" }).click();
  const dialog = page.getByRole("dialog", { name: "Add a step" });
  await dialog.getByRole("group", { name: "Categories" }).getByRole("button", { name: "Navigation" }).click();
  for (const label of ["Open new tab", "Switch tab", "Wait for a new tab", "Close tab"]) {
    await expect(dialog.getByRole("option").filter({ hasText: label }).first()).toBeVisible();
  }
  await dialog.getByRole("combobox").fill("click");
  await dialog.getByRole("option").filter({ hasText: /^Click/ }).first().click();
  const field = page.getByRole("combobox", { name: "New tab" });
  await expect(field).toContainText("Stay on this tab");
  await field.click();
  await page.getByRole("option", { name: "Switch to the tab that opens (up to 10 s)" }).click();
  await expect(field).toContainText("Switch to the tab that opens");
});
