// #214: "auto" in Latin America is es-419 with Chrome's own list; #215: no window bigger than its screen.
import { test } from "node:test";
import assert from "node:assert/strict";
import { countryToLocale, countryToTimezone } from "../dist/autoResolve.js";
import { acceptLanguageHeader, chromeLanguages } from "../dist/languages.js";
import { applyScreenStrategy, fitWindowToScreen } from "../dist/screen.js";

test("Hispanic America resolves to es-419, as the launcher's table does", () => {
  for (const cc of ["PE", "MX", "AR", "CO", "CL", "VE", "EC", "BO", "PY", "UY", "CR", "PA", "DO", "GT", "HN", "SV", "NI", "PR", "CU", "pe"]) {
    assert.equal(countryToLocale(cc), "es-419", cc);
  }
  assert.equal(countryToLocale("ES"), "es-ES");
  assert.equal(countryToLocale("EE"), "et-EE");
  assert.equal(countryToLocale("JO"), "ar");
  assert.equal(countryToLocale("ZZ"), "en-US");
});

test("Arabic is Chrome's bare ar, and every country with its own language has its own zone", () => {
  for (const cc of ["SA", "AE", "EG", "JO"]) assert.equal(countryToLocale(cc), "ar", cc);
  const A = "A".charCodeAt(0);
  for (let i = 0; i < 26; i++) {
    for (let j = 0; j < 26; j++) {
      const cc = String.fromCharCode(A + i, A + j);
      if (countryToLocale(cc) !== "en-US" || cc === "US") assert.notEqual(countryToTimezone(cc), "UTC", cc);
    }
  }
  assert.equal(countryToTimezone("PE"), "America/Lima");
});

test("the list and header are Chrome's", () => {
  assert.deepEqual(chromeLanguages("es-419"), ["es-419", "es"]);
  assert.deepEqual(chromeLanguages("es-ES"), ["es-ES", "es"]);
  assert.deepEqual(chromeLanguages("es-PE"), ["es-PE", "es-419", "es"]);
  assert.deepEqual(chromeLanguages("en-GB"), ["en-GB", "en-US", "en"]);
  assert.deepEqual(chromeLanguages("de-AT"), ["de-AT", "de-DE", "de", "en-US", "en"]);
  assert.equal(acceptLanguageHeader(chromeLanguages("es-419")), "es-419,es;q=0.9");
  assert.equal(acceptLanguageHeader(chromeLanguages("de-DE")), "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7");
});

const screen = () => ({ width: 1920, height: 1080, avail_width: 1920, avail_height: 1032 });

test("a window bigger than its screen is fitted, in the profile mode too", () => {
  const cfg = { screen: screen(), window: { outer_width: 2560, outer_height: 1391, inner_width: 2560, inner_height: 1304, keep_focus: true } };
  applyScreenStrategy(cfg, "profile");
  assert.deepEqual(cfg.window, { outer_width: 1920, outer_height: 1031, inner_width: 1920, inner_height: 944, keep_focus: true });
  assert.equal(fitWindowToScreen(cfg), false, "a fitted window stays");
});

test("a window that fits and a phone are left alone", () => {
  const fits = { screen: screen(), window: { outer_width: 1280, outer_height: 800, inner_width: 1280, inner_height: 713 } };
  const before = structuredClone(fits);
  assert.equal(fitWindowToScreen(fits), false);
  assert.deepEqual(fits, before);
  const phone = { client_hints: { mobile: true }, screen: { width: 412, height: 892 }, window: { outer_width: 980, outer_height: 1800 } };
  assert.equal(fitWindowToScreen(phone), false);
  assert.equal(phone.window.outer_width, 980);
});
