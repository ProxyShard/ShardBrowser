import { expect, test, type Page } from "@playwright/test";
import { openApp } from "./support/app";
import { ADMIN_INVITE, ADMIN_TEAM, dialog, folderRow, folders, joinTeam, memberRow, openTeamPage } from "./support/team";

type MockWindow = {
  __TAURI_INTERNALS__: { invoke: (command: string, ...args: unknown[]) => Promise<unknown> };
  __shardxMock: {
    state: { teamServers: Record<string, { folders: { name: string; color: string }[] }> };
    emit: (event: string, payload: string) => void;
    teamStatus: (status: { state: "offline" | "ready" }) => void;
  };
  __teamReplyHeld?: boolean;
  __releaseTeamReply?: () => void;
};

async function openAdmin(page: Page) {
  await openApp(page, { section: "profiles" });
  await joinTeam(page, ADMIN_INVITE);
  await openTeamPage(page);
  await expect(folderRow(page, "Ads")).toBeVisible();
}

/** The mock server handles the call, but the launcher receives its answer on demand. */
async function holdTeamReply(page: Page, command: "team_admin_overview" | "team_admin_folder_create") {
  await page.evaluate((heldCommand) => {
    const w = window as unknown as MockWindow;
    const ipc = w.__TAURI_INTERNALS__;
    const invoke = ipc.invoke.bind(ipc);
    const held = new Promise<void>((resolve) => {
      w.__releaseTeamReply = () => { ipc.invoke = invoke; resolve(); };
    });
    ipc.invoke = async (command, ...args) => {
      const result = await invoke(command, ...args);
      if (command === heldCommand) {
        w.__teamReplyHeld = true;
        await held;
      }
      return result;
    };
  }, command);
}

const waitForHeldReply = (page: Page) => expect.poll(() => page.evaluate(() => (window as unknown as MockWindow).__teamReplyHeld)).toBe(true);
const releaseReply = (page: Page) => page.evaluate(() => (window as unknown as MockWindow).__releaseTeamReply?.());

test("an open team overview keeps its rows while reading a folder change from another device", async ({ page }) => {
  await openAdmin(page);
  await holdTeamReply(page, "team_admin_overview");
  await page.evaluate((id) => {
    const mock = (window as unknown as MockWindow).__shardxMock;
    mock.state.teamServers[id].folders.push({ name: "New territory", color: "" });
    mock.emit("store-changed", "folders");
  }, ADMIN_TEAM);

  await waitForHeldReply(page);
  await expect(folderRow(page, "Ads")).toBeVisible();
  await expect(memberRow(page, "m-dana")).toBeVisible();
  await expect(folderRow(page, "New territory")).toHaveCount(0);
  await releaseReply(page);
  await expect(folderRow(page, "New territory")).toBeVisible();
});

test("an open team overview refreshes when the team server answers again", async ({ page }) => {
  await openAdmin(page);
  await page.evaluate((id) => {
    const mock = (window as unknown as MockWindow).__shardxMock;
    mock.teamStatus({ state: "offline" });
    mock.state.teamServers[id].folders.push({ name: "Added while away", color: "" });
  }, ADMIN_TEAM);

  await expect(page.locator('[data-team-status="offline"]')).toBeVisible();
  await expect(folderRow(page, "Ads")).toBeVisible();
  await expect(folderRow(page, "Added while away")).toHaveCount(0);
  await page.evaluate(() => (window as unknown as MockWindow).__shardxMock.teamStatus({ state: "ready" }));
  await expect(folderRow(page, "Added while away")).toBeVisible();
});

test("a team folder appears once when an overview refresh arrives before its create reply", async ({ page }) => {
  await openAdmin(page);
  await holdTeamReply(page, "team_admin_folder_create");
  await folders(page).getByRole("button", { name: "New folder" }).click();
  await dialog(page).getByRole("textbox", { name: "Name" }).fill("New campaign");
  await dialog(page).getByRole("button", { name: "Create folder" }).click();
  await waitForHeldReply(page);
  await page.evaluate(() => (window as unknown as MockWindow).__shardxMock.emit("store-changed", "folders"));

  const row = folderRow(page, "New campaign");
  await expect(row).toHaveCount(1);
  await expect(dialog(page)).toBeVisible();
  await releaseReply(page);
  await expect(dialog(page)).toHaveCount(0);
  await expect(row).toHaveCount(1);
});
