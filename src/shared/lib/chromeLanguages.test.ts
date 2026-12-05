// node --test: the language list and header a profile gets for a language, as Chrome builds
// them and as the backend does (chrome_languages.rs) (#214).
import { test } from "node:test";
import assert from "node:assert/strict";
import { acceptLanguageHeader, chromeLanguages, chromePack } from "./chromeLanguages.ts";

test("a tag that leads its pack gives Chrome's own default list", () => {
  assert.deepEqual(chromeLanguages("en-US"), ["en-US", "en"]);
  assert.deepEqual(chromeLanguages("es-419"), ["es-419", "es"]);
  assert.deepEqual(chromeLanguages("es-ES"), ["es-ES", "es"]);
  assert.deepEqual(chromeLanguages("en-GB"), ["en-GB", "en-US", "en"]);
  assert.deepEqual(chromeLanguages("de-DE"), ["de-DE", "de", "en-US", "en"]);
  assert.deepEqual(chromeLanguages("zh-CN"), ["zh-CN", "zh"]);
  assert.deepEqual(chromeLanguages("vi-VN"), ["vi-VN", "vi", "fr-FR", "fr", "en-US", "en"]);
});

test("a regional tag goes in front of its pack's list", () => {
  assert.deepEqual(chromeLanguages("es-PE"), ["es-PE", "es-419", "es"]);
  assert.deepEqual(chromeLanguages("es-MX"), ["es-MX", "es-419", "es"]);
  assert.deepEqual(chromeLanguages("en-AU"), ["en-AU", "en-GB", "en-US", "en"]);
  assert.deepEqual(chromeLanguages("ja-JP"), ["ja-JP", "ja", "en-US", "en"]);
  assert.deepEqual(chromeLanguages("no-NO"), ["no-NO", "nb-NO", "nb", "no", "nn", "en-US", "en"]);
});

test("the header is the one Chrome sends", () => {
  const h = (tag: string) => acceptLanguageHeader(chromeLanguages(tag));
  assert.equal(h("en-US"), "en-US,en;q=0.9");
  assert.equal(h("es-419"), "es-419,es;q=0.9");
  assert.equal(h("es-PE"), "es-PE,es-419;q=0.9,es;q=0.8");
  assert.equal(h("de-DE"), "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7");
  assert.equal(acceptLanguageHeader(["es-PE", "en-US"]), "es-PE,es;q=0.9,en-US;q=0.8,en;q=0.7");
});

test("packs follow Chrome's matcher", () => {
  assert.equal(chromePack("es-PE"), "es-419");
  assert.equal(chromePack("es-ES"), "es");
  assert.equal(chromePack("en-CA"), "en-GB");
  assert.equal(chromePack("pt-AO"), "pt-PT");
  assert.equal(chromePack("kk-KZ"), "en-US");
});
