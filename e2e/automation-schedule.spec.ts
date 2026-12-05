import { expect, test, type Page } from "@playwright/test";
import { openApp, reloadApp } from "./support/app";

// Scheduled runs (#220): the editor's Schedule popover writes the draft, Save
// stores it bound to this computer, and the card says when it runs next. The
// mock's clock stands at 2026-09-01 12:00 UTC (a Tuesday), its zone UTC.

type Sched = { enabled: boolean; kind: string; at: string; every_minutes: number; times: string[]; days: number[]; device_id: string; device_name: string; since: number };
type Mock = { __shardxMock: { state: { automation: { id: string; schedule?: Sched | null }[] }; save: () => void; calls: Record<string, number> } };

const card = (page: Page, name = "Pricing scrape 6h") => page.locator("[role='listitem'][data-row-id]", { hasText: name });
const saveButton = (page: Page) => page.locator("[data-editor-save]").getByRole("button", { name: "Save", exact: true });
const backToList = (page: Page) => page.locator("main header").getByRole("button", { name: "Projects", exact: true });
const stored = (page: Page) => page.evaluate(() => (window as unknown as Mock).__shardxMock.state.automation.find((p) => p.id === "proj-pricing")!.schedule ?? null);

async function openSchedule(page: Page) {
  await page.getByText("Pricing scrape 6h", { exact: true }).click();
  await page.locator("main header [data-schedule-button]").click();
  const pop = page.getByRole("dialog", { name: "Schedule" });
  await expect(pop).toBeVisible();
  return pop;
}

async function pickKind(page: Page, pop: ReturnType<Page["getByRole"]>, kind: string) {
  await pop.getByRole("combobox", { name: "Repeat" }).click();
  await page.getByRole("option", { name: kind, exact: true }).click();
}

/** A schedule saved behind the app's back, then the page read again. */
async function withSchedule(page: Page, s: Partial<Sched>) {
  await page.evaluate((s) => {
    const w = window as unknown as Mock;
    w.__shardxMock.state.automation.find((p) => p.id === "proj-pricing")!.schedule = {
      enabled: true, kind: "daily", at: "", every_minutes: 60, times: ["09:00"], days: [], device_id: "mock-device", device_name: "This Mac", since: 1, ...s,
    };
    w.__shardxMock.save();
  }, s);
  await reloadApp(page);
}

test("a daily schedule is a draft until Save, then the card shows the next run", async ({ page }) => {
  await openApp(page, { section: "automation" });
  const pop = await openSchedule(page);
  await expect(pop.getByRole("switch", { name: "Run on a schedule" })).not.toBeChecked();
  await pop.getByRole("switch", { name: "Run on a schedule" }).check();
  // 09:00 has passed at noon: the first run is tomorrow, and nothing is stored yet.
  await expect(pop.locator("[data-schedule-next]")).toHaveText("After you save, the next run is tomorrow at 9:00 AM");
  expect(await stored(page)).toBeNull();
  await page.keyboard.press("Escape");
  await expect(page.locator("main header [data-schedule-button]")).toHaveText("Scheduled");

  await saveButton(page).click();
  await expect(saveButton(page)).toBeDisabled();
  const s = (await stored(page))!;
  expect(s).toMatchObject({ enabled: true, kind: "daily", times: ["09:00"], device_id: "mock-device", device_name: "This Mac" });
  expect(s.since).toBeGreaterThan(0);

  await backToList(page).click();
  await expect(card(page).locator("[data-schedule-line]")).toHaveText("Next run tomorrow at 9:00 AM");
  // A project without a schedule has no such line.
  await expect(page.locator("[data-schedule-line]")).toHaveCount(1);
});

test("an interval counts from the save, and the times a weekday rule needs are asked for", async ({ page }) => {
  await openApp(page, { section: "automation" });
  const pop = await openSchedule(page);
  await pop.getByRole("switch", { name: "Run on a schedule" }).check();
  await pickKind(page, pop, "At an interval");
  await pop.getByRole("textbox", { name: "Every" }).fill("45");
  await expect(pop.locator("[data-schedule-next]")).toHaveText("After you save, the next run is today at 12:45 PM");
  await pop.getByRole("combobox", { name: "Unit" }).click();
  await page.getByRole("option", { name: "Hours", exact: true }).click();
  await pop.getByRole("textbox", { name: "Every" }).fill("2");
  await expect(pop.locator("[data-schedule-next]")).toHaveText("After you save, the next run is today at 2:00 PM");

  // On chosen days: weekdays at 09:00 to start with; none left is not a schedule.
  await pickKind(page, pop, "On chosen days");
  await expect(pop.locator("[data-schedule-next]")).toHaveText("After you save, the next run is tomorrow at 9:00 AM");
  for (const d of ["Mon", "Tue", "Wed", "Thu", "Fri"]) await pop.getByRole("button", { name: d, exact: true }).click();
  await expect(pop.locator("[data-schedule-problem]")).toHaveText("Pick at least one day");
  await pop.getByRole("button", { name: "Sat", exact: true }).click();
  await expect(pop.locator("[data-schedule-problem]")).toHaveCount(0);
  await pop.getByRole("textbox", { name: "Times" }).fill("18:30, 7:15");
  await expect(pop.locator("[data-schedule-next]")).toHaveText("After you save, the next run is Sat at 7:15 AM");
  await pop.getByRole("textbox", { name: "Times" }).fill("18:30, lunch");
  await expect(pop.locator("[data-schedule-problem]")).toHaveText("Enter times as HH:MM, separated by commas");

  await page.keyboard.press("Escape");
  await saveButton(page).click();
  await expect(saveButton(page)).toBeDisabled();
  // What reached the draft was the last schedule that could run.
  expect(await stored(page)).toMatchObject({ kind: "weekly", days: [6], times: ["07:15", "18:30"] });
});

test("a schedule held by another computer says so and can be moved here", async ({ page }) => {
  await openApp(page, { section: "automation" });
  await withSchedule(page, { device_id: "dev-office", device_name: "Office PC" });
  await expect(card(page).locator("[data-schedule-line]")).toHaveText("Scheduled on “Office PC”");

  const pop = await openSchedule(page);
  await expect(pop.locator("[data-schedule-status]")).toContainText("Runs on “Office PC”.");
  await pop.getByRole("button", { name: "Run on this computer instead" }).click();
  await page.keyboard.press("Escape");
  await saveButton(page).click();
  await expect(saveButton(page)).toBeDisabled();
  expect(await stored(page)).toMatchObject({ device_id: "mock-device", since: 1 });
  await backToList(page).click();
  await expect(card(page).locator("[data-schedule-line]")).toHaveText("Next run tomorrow at 9:00 AM");
});

test("the last scheduled run is told on the card and in the popover, after a restart too", async ({ page }) => {
  await openApp(page, { section: "automation" });
  const twoHoursAgo = Math.floor(Date.parse("2026-09-01T10:00:00Z") / 1000);
  // What the timer kept on disk, there from the page's first moment.
  await page.addInitScript((at) => {
    (window as unknown as { __shardxMockScheduleLast: unknown }).__shardxMockScheduleLast = {
      "proj-pricing": { due: at, at, result: "failed", note: "" },
    };
  }, twoHoursAgo);
  await withSchedule(page, {});
  // The kept outcome stands in for a run this session has not seen.
  await expect(card(page).locator("[data-run-status]")).toHaveText("Scheduled run failed 2 h ago");
  await expect(card(page).locator("[data-run-status]")).toHaveAttribute("data-scheduled", "");

  const pop = await openSchedule(page);
  await expect(pop.locator("[data-schedule-last]")).toHaveAttribute("data-result", "failed");
  await expect(pop.locator("[data-schedule-last]")).toContainText("Scheduled run failed 2 h ago");
  await expect(pop.locator("[data-schedule-next]")).toHaveText("Next run tomorrow at 9:00 AM");
});
