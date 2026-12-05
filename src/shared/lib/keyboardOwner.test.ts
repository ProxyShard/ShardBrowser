// node --test: which focus leaves the page's own keys alone (`npm run test:unit`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { keyboardIsTaken } from "./keyboardOwner.ts";

/** A stand-in element: a tag, attributes and a parent, with what the rule reads. */
class FakeEl {
  tag: string;
  attrs: Record<string, string>;
  parent: FakeEl | null;
  constructor(tag: string, attrs: Record<string, string> = {}, parent: FakeEl | null = null) {
    this.tag = tag;
    this.attrs = attrs;
    this.parent = parent;
    page.push(this);
  }
  get type(): string { return this.attrs.type ?? "text"; }
  get isContentEditable(): boolean {
    for (let at: FakeEl | null = this; at; at = at.parent) {
      const v = at.attrs.contenteditable;
      if (v !== undefined) return v !== "false";
    }
    return false;
  }
  matches(sel: string): boolean {
    return sel.split(",").map((s) => s.trim()).some((s) => {
      const attr = /^\[([\w-]+)(?:="([^"]*)")?\]$/.exec(s);
      if (attr) return attr[1] in this.attrs && (attr[2] === undefined || this.attrs[attr[1]] === attr[2]);
      return this.tag === s;
    });
  }
  closest(sel: string): FakeEl | null {
    for (let at: FakeEl | null = this; at; at = at.parent) if (at.matches(sel)) return at;
    return null;
  }
  querySelector(): null { return null; }
}

// Every element made since the last `fresh()`: what `document` finds.
let page: FakeEl[] = [];
Object.assign(globalThis, {
  HTMLElement: FakeEl,
  document: { querySelectorAll: (sel: string) => page.filter((e) => e.matches(sel)) },
});

function fresh(): FakeEl {
  page = [];
  return new FakeEl("body");
}
const taken = (el: FakeEl | null) => keyboardIsTaken(el as unknown as EventTarget);
const popover = (body: FakeEl, attrs: Record<string, string> = {}) => new FakeEl("div", { role: "dialog", ...attrs }, body);
const toggle = (parent: FakeEl) => new FakeEl("input", { type: "checkbox", role: "switch" }, new FakeEl("label", {}, parent));

test("a switch in an open popover leaves Esc to the popover (#220)", () => {
  const body = fresh();
  assert.equal(taken(toggle(popover(body))), true);
  assert.equal(taken(new FakeEl("input", { type: "radio" }, popover(fresh()))), true);
});

test("a checkbox or switch with no overlay open keeps the page's keys (fix round 1, finding 3)", () => {
  const body = fresh();
  const row = new FakeEl("div", { role: "row" }, body);
  assert.equal(taken(new FakeEl("input", { type: "checkbox" }, row)), false);
  assert.equal(taken(toggle(body)), false);
});

test("a list's checkbox while a menu is open elsewhere: the menu has the keyboard", () => {
  const body = fresh();
  const box = new FakeEl("input", { type: "checkbox" }, new FakeEl("div", { role: "row" }, body));
  new FakeEl("div", { role: "menu" }, body);
  assert.equal(taken(box), true);
});

test("a popover on its way out no longer has the keyboard (ANIM-03)", () => {
  const body = fresh();
  assert.equal(taken(toggle(popover(body, { "data-ending-style": "" }))), false);
});

test("text fields and surfaces with their own keys have it with or without an overlay", () => {
  const body = fresh();
  for (const type of ["text", "search", "number", "password"]) assert.equal(taken(new FakeEl("input", { type }, body)), true, type);
  assert.equal(taken(new FakeEl("textarea", {}, body)), true);
  assert.equal(taken(new FakeEl("span", {}, new FakeEl("div", { role: "combobox" }, body))), true);
  assert.equal(taken(new FakeEl("canvas", {}, new FakeEl("div", { "data-own-keys": "" }, body))), true);
  assert.equal(taken(new FakeEl("p", {}, new FakeEl("div", { contenteditable: "true" }, body))), true);
  assert.equal(taken(new FakeEl("input", { type: "text" }, popover(body))), true);
});

test("with nothing focused, only an open overlay takes the keys", () => {
  const body = fresh();
  assert.equal(taken(null), false);
  assert.equal(taken(body), false);
  assert.equal(taken(new FakeEl("button", {}, body)), false);
  popover(body);
  assert.equal(taken(null), true);
  assert.equal(taken(body), true);
});
