// Browser E2E for a facade under a parent with the five verbs (ADR 0065): the console
// asks for the project, then lists, creates, edits (`PATCH`), clears a field (`null`)
// and deletes (`DELETE`). Exits non-zero on the first failed assertion.

import { chromium } from "playwright";
import assert from "node:assert/strict";

const BASE = process.env.ADMIN_E2E_BASE || "http://127.0.0.1:8099";
const TOKEN = "ops-token";
const PROJECT = "p/1 ç"; // a value that must be escaped in a path

const log = (step) => console.log(`  ✓ ${step}`);

const browser = await chromium.launch({ channel: "chrome", headless: true });
let failed = false;
try {
  const page = await browser.newPage();
  page.on("pageerror", (e) => { failed = true; console.error("  page error:", e.message); });
  page.on("dialog", (d) => d.accept());
  const sent = [];
  page.on("request", (r) => {
    const { pathname, search } = new URL(r.url());
    if (pathname.startsWith("/v1/")) sent.push({ call: `${r.method()} ${pathname}`, search, body: r.postData() });
  });
  const last = (method) => sent.filter((s) => s.call.startsWith(method + " ")).at(-1);

  await page.goto(`${BASE}/admin`, { waitUntil: "networkidle" });
  await page.fill("#token", TOKEN);
  await page.locator("#token").blur();
  const card = page.locator(".res", { has: page.locator("h2", { hasText: "Disks" }) });
  await card.locator("table.tbl").waitFor({ timeout: 5000 });
  await card.locator(".rowmsg", { hasText: "fill in project" }).waitFor();
  assert.equal(sent.length, 0, "nothing is asked before the project is known");
  log("the console asks for the parent first");

  // The parent, then create. A quote in a name must survive the editor.
  await card.locator('[data-parent="project"]').fill(PROJECT);
  await card.locator('[data-parent="project"]').blur();
  await card.locator(".rowmsg", { hasText: "no records yet" }).waitFor();
  const path = `/v1/projects/${encodeURIComponent(PROJECT)}/disks`;
  assert.equal(last("GET").call, `GET ${path}`);
  const form = card.locator("form.op");
  const name = 'say "hi" <b>';
  await form.locator('[data-k="name"]').fill(name);
  await form.locator('[data-k="gib"]').fill("20");
  await form.locator('button[type="submit"]').click();
  const row = card.locator("tbody tr", { hasText: name });
  await row.waitFor({ timeout: 5000 });
  assert.deepEqual([last("POST").call, JSON.parse(last("POST").body)], [`POST ${path}`, { name, gib: 20 }]);
  log("create → POST under the parent, and the row appears");

  // Edit: a number and a text go with their types, and an untouched field is left out.
  const edit = async (change) => {
    await row.locator("button", { hasText: "Edit" }).click();
    await card.locator("tbody [data-save]").waitFor();
    await change(card.locator("tbody"));
    await card.locator("tbody [data-save]").click();
    await row.locator("button", { hasText: "Edit" }).waitFor({ timeout: 5000 });
    return JSON.parse(last("PATCH").body);
  };
  let body = await edit(async (f) => {
    assert.equal(await f.locator('[data-k="name"]').inputValue(), name);
    await f.locator('[data-k="quota"]').fill("5");
    await f.locator('[data-k="note"]').fill("123");
  });
  assert.equal(last("PATCH").call, `PATCH ${path}/1`);
  assert.deepEqual(body, { name, quota: 5, note: "123" });
  assert.deepEqual(await row.locator("td").allTextContents(), ["1", name, "20", "5", "123", "EditDelete"]);
  log("edit → PATCH on the record, each value with its type");

  body = await edit((f) => f.locator('[data-clear="quota"]').check());
  assert.deepEqual(body, { name, quota: null });
  assert.equal((await row.locator("td").allTextContents())[3], "", "the quota is gone");
  assert.equal((await row.locator("td").allTextContents())[4], "123", "the note stays");
  log("clear → null for one field, and the others are left out");

  // Another project has none of it.
  await card.locator('[data-parent="project"]').fill("other");
  await card.locator('[data-parent="project"]').blur();
  await card.locator(".rowmsg", { hasText: "no records yet" }).waitFor();
  assert.equal(await row.count(), 0);
  // `..` would reach another route: it is refused here and nothing is sent.
  const before = sent.length;
  await card.locator('[data-parent="project"]').fill("..");
  await card.locator('[data-parent="project"]').blur();
  await card.locator(".rowmsg", { hasText: "fill in project" }).waitFor();
  assert.equal(sent.length, before);
  await card.locator('[data-parent="project"]').fill(PROJECT);
  await card.locator('[data-parent="project"]').blur();
  await row.waitFor();
  log("another parent → its own rows; `..` is refused");

  await row.locator("button", { hasText: "Delete" }).click();
  await row.waitFor({ state: "detached", timeout: 5000 });
  assert.deepEqual([last("DELETE").call, last("DELETE").body], [`DELETE ${path}/1`, null]);
  log("delete → DELETE on the record, with no body");

  console.log("nested facade E2E:", failed ? "FAIL" : "PASS");
} catch (err) {
  failed = true;
  console.error("nested facade E2E: FAIL\n", err);
} finally {
  await browser.close();
}
process.exit(failed ? 1 : 0);
