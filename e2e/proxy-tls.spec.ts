import { expect, test, type Page } from "@playwright/test";
import { openApp } from "./support/app";

// TLS to an HTTP proxy (CONTRACT §4): the Secure badge, and the start's question under "ask".
const row = (page: Page, name: string) => page.locator("[role='row'][data-profile-id]", { hasText: name });
const pill = (page: Page, name: string) => row(page, name).locator("[data-cell='status'] [data-pill='status']");
const tlsOn = (page: Page) =>
  page.addInitScript(() => { (window as unknown as { __shardxMockProxyTls: boolean }).__shardxMockProxyTls = true; });
const answers = (page: Page) =>
  page.evaluate(() => (window as unknown as { __shardxMockTlsAnswers?: (string | null)[] }).__shardxMockTlsAnswers ?? []);
const TITLE = "Start “eBay DE buyer” with TLS to the proxy?";

/** The seed runs it: stopped first, then Start, which asks. */
async function startEbay(page: Page) {
  await openApp(page);
  await row(page, "eBay DE buyer").hover();
  await row(page, "eBay DE buyer").getByRole("button", { name: "Stop" }).click();
  await expect(pill(page, "eBay DE buyer")).toHaveAttribute("data-state", "idle");
  await row(page, "eBay DE buyer").hover();
  await row(page, "eBay DE buyer").getByRole("button", { name: "Start" }).click();
  return page.getByRole("dialog", { name: TITLE });
}

test("an HTTP proxy that passes the TLS check shows Secure beside UDP, and says what it means", async ({ page }) => {
  await tlsOn(page);
  await openApp(page, { section: "proxies" });
  await page.locator("[role='row'][data-proxy-id]", { hasText: "ISP Frankfurt" }).locator("[data-cell='name']").click();
  const peek = page.locator("aside[data-peek='proxy']");
  await peek.getByRole("button", { name: "Test now" }).click();
  const secure = peek.locator("[data-proxy-secure]");
  await expect(secure).toHaveText("Secure");
  await secure.hover();
  await expect(page.getByRole("tooltip")).toHaveText("Traffic to the proxy is encrypted with TLS: no one along the way can see it");
});

test("a start asks With TLS, Without TLS or Set in Settings, and the answer goes with the start", async ({ page }) => {
  await tlsOn(page);
  const dialog = await startEbay(page);
  await expect(dialog.getByRole("button", { name: "Set in Settings" })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Without TLS" })).toBeVisible();
  await dialog.getByRole("button", { name: "With TLS" }).click();
  await expect(pill(page, "eBay DE buyer")).toHaveText("Running");
  expect(await answers(page)).toEqual(["tls"]);
});

test("Set in Settings starts nothing and opens Settings on the TLS row", async ({ page }) => {
  await tlsOn(page);
  const dialog = await startEbay(page);
  await dialog.getByRole("button", { name: "Set in Settings" }).click();
  const setting = page.locator("main [data-setting='proxy-tls']");
  await expect(setting).toBeInViewport();
  await expect(setting).toContainText("TLS for HTTP proxies");
  await expect(setting.getByRole("combobox")).toBeFocused();
  expect(await answers(page)).toEqual([]);
});

test("with the setting at With TLS, nothing is asked", async ({ page }) => {
  await tlsOn(page);
  await openApp(page);
  await page.evaluate(() => {
    const m = (window as unknown as { __shardxMock: { state: { settings: { proxy_tls?: string } } } }).__shardxMock;
    m.state.settings.proxy_tls = "tls";
  });
  await row(page, "eBay DE buyer").hover();
  await row(page, "eBay DE buyer").getByRole("button", { name: "Stop" }).click();
  await expect(pill(page, "eBay DE buyer")).toHaveAttribute("data-state", "idle");
  await row(page, "eBay DE buyer").hover();
  await row(page, "eBay DE buyer").getByRole("button", { name: "Start" }).click();
  await expect(pill(page, "eBay DE buyer")).toHaveText("Running");
  await expect(page.getByRole("dialog", { name: TITLE })).toHaveCount(0);
  expect(await answers(page)).toEqual([null]);
});
