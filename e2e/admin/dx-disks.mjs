// Browser E2E for the second console, `/admin/dx` (ADR 0016), on a facade under a parent
// with the five verbs (ADR 0065). It runs the vendored bundle under the page's own CSP: the
// console asks for the project, then lists, creates, edits (`PATCH`), clears a field
// (`null`) and deletes (`DELETE`). Exits non-zero on the first failed assertion.

import { chromium } from "playwright";
import assert from "node:assert/strict";

const BASE = process.env.ADMIN_E2E_BASE || "http://127.0.0.1:8099";
const PROJECT = "p/1 ç"; // a value that must be escaped in a path

const log = (step) => console.log(`  ✓ ${step}`);

const browser = await chromium.launch({ channel: "chrome", headless: true });
let failed = false;
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  page.on("pageerror", (e) => { failed = true; console.error("  page error:", e.message); });
  page.on("dialog", (d) => d.accept());
  await page.addInitScript(() => {
    window.__csp = [];
    document.addEventListener("securitypolicyviolation", (e) => window.__csp.push(e.violatedDirective));
  });
  // Each answer of the contract's routes: the call, its status and the body that was sent.
  const sent = [];
  page.on("response", (r) => {
    const { pathname } = new URL(r.url());
    if (!pathname.startsWith("/v1/")) return;
    const body = r.request().postData();
    sent.push({ call: `${r.request().method()} ${pathname} ${r.status()}`, body: body && JSON.parse(body) });
  });
  const last = (method) => sent.filter((s) => s.call.startsWith(method + " ")).at(-1);
  const said = (text) => page.locator(".rowmsg", { hasText: text }).waitFor();
  const signIn = async (token) => {
    await page.fill("#token", token);
    await page.locator("#token").blur();
  };
  const choose = async (project) => {
    await page.fill('[data-parent="project"]', project);
    await page.locator('[data-parent="project"]').blur();
  };

  await page.goto(`${BASE}/admin/dx`, { waitUntil: "networkidle" });
  await signIn("clerk-token");
  await page.locator('form.op [data-k="username"]').first().waitFor();
  log("a facade with no list → a form for each operation, with its fields");

  await signIn("ops-token");
  await said("fill in project");
  assert.deepEqual(sent, [], "nothing is asked before the project is known");
  log("the console asks for the parent first");

  await choose(PROJECT);
  await said("no records yet");
  const path = `/v1/projects/${encodeURIComponent(PROJECT)}/disks`;
  assert.equal(last("GET").call, `GET ${path} 200`);
  const name = 'say "hi" <b>';
  await page.fill('form.create [data-k="name"]', name);
  await page.fill('form.create [data-k="gib"]', "20");
  await page.click("form.create button");
  const row = page.locator("tbody tr", { hasText: name });
  await row.waitFor();
  assert.deepEqual(last("POST"), { call: `POST ${path} 201`, body: { name, gib: 20 } });
  log("create → POST under the parent, and the row appears");

  const edit = async (change) => {
    await page.click("[data-edit]");
    await change(page.locator("form.edit"));
    await page.click("[data-save]");
    await page.locator("[data-edit]").waitFor();
    assert.equal(last("PATCH").call, `PATCH ${path}/1 200`);
    return last("PATCH").body;
  };
  const cells = async () => (await row.locator("td").allTextContents()).slice(0, 5);
  let body = await edit(async (form) => {
    assert.equal(await form.locator('[data-k="name"]').inputValue(), name);
    await form.locator('[data-k="quota"]').fill("5");
    await form.locator('[data-k="note"]').fill("123");
  });
  assert.deepEqual(body, { name, quota: 5, note: "123" });
  assert.deepEqual(await cells(), ["1", name, "20", "5", "123"]);
  log("edit → PATCH on the record, each value with its type");

  body = await edit((form) => form.locator('[data-clear="quota"]').check());
  assert.deepEqual(body, { name, quota: null });
  assert.deepEqual(await cells(), ["1", name, "20", "", "123"]);
  log("clear → null for one field, and the others are left out");

  await choose("other");
  await said("no records yet");
  assert.equal(await row.count(), 0);
  // `..` would reach another route: it is refused here and nothing is sent.
  const before = sent.length;
  await choose("..");
  await said("fill in project");
  assert.equal(sent.length, before);
  await choose(PROJECT);
  await row.waitFor();
  log("another parent → its own rows; `..` is refused");

  await page.click("[data-delete]");
  await said("deleted");
  assert.deepEqual(last("DELETE"), { call: `DELETE ${path}/1 204`, body: null });
  assert.equal(await row.count(), 0);
  log("delete → DELETE on the record, with no body");

  assert.deepEqual(await page.evaluate(() => window.__csp), [], "CSP violations");
  log("nothing broke the page's CSP");

  console.log("dxjs console E2E:", failed ? "FAIL" : "PASS");
} catch (err) {
  failed = true;
  console.error("dxjs console E2E: FAIL\n", err);
} finally {
  await browser.close();
}
process.exit(failed ? 1 : 0);
