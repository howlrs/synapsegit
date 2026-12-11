import { isolatedTest as test, inboxTest, expect, original, current, output, waitForCreatorUploadReady } from "./fixtures.mjs";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { deflateSync } from "node:zlib";

function tiff(gps) {
  const bytes = Buffer.alloc(40); bytes.set([73, 73, 42, 0, 8, 0, 0, 0, 1, 0]);
  bytes.writeUInt16LE(gps ? 0x8825 : 0x0100, 10); bytes.writeUInt16LE(4, 12);
  bytes.writeUInt32LE(1, 14); bytes.writeUInt32LE(32, 18); return bytes;
}
function jpeg(gps) { const exif = tiff(gps); return Buffer.concat([Buffer.from([255,216,255,225,0,exif.length + 8]), Buffer.from("Exif\0\0"), exif, Buffer.from([255,218,0,8,1,1,0,0,63,0,0,255,217])]); }
function crc(type, data) { let value=0xffffffff;for(const byte of Buffer.concat([Buffer.from(type),data])){value^=byte;for(let i=0;i<8;i++)value=value&1?(value>>>1)^0xedb88320:value>>>1;}return (~value)>>>0; }
function chunk(type, data) { const out=Buffer.alloc(12+data.length);out.writeUInt32BE(data.length);out.write(type,4);data.copy(out,8);out.writeUInt32BE(crc(type,data),8+data.length);return out; }
function png(...metadata) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(1, 0); ihdr.writeUInt32BE(1, 4); ihdr.set([8, 2, 0, 0, 0], 8);
  return Buffer.concat([
    Buffer.from([137,80,78,71,13,10,26,10]), chunk("IHDR", ihdr), ...metadata,
    chunk("IDAT", deflateSync(Buffer.from([0, 0, 0, 0]))), chunk("IEND", Buffer.alloc(0)),
  ]);
}
function pngGps() { return png(chunk("eXIf", tiff(true))); }
function pngCompressedXmp() { return png(chunk("iTXt", Buffer.concat([Buffer.from("XML:com.adobe.xmp\0"), Buffer.from([1,0,0,0])]))); }
const file = (name, buffer) => ({ name, mimeType: "application/octet-stream", buffer });

test("location warnings appear before import and remain scoped to each selected file", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/reviews/import`);
  const fields = page.locator("[data-creator-file]");
  const original = fields.nth(0), current = fields.nth(1), output = fields.nth(2);
  await original.locator('input[type="file"]').setInputFiles(file("gps.jpg", jpeg(true)));
  await expect(original.locator("[data-creator-metadata-warning]")).toBeVisible();
  await expect(original.locator("[data-creator-metadata-warning]")).toContainText("位置情報");
  await expect(current.locator("[data-creator-metadata-warning]")).toBeHidden();
  await current.locator('input[type="file"]').setInputFiles(file("gps.png", pngGps()));
  await expect(current.locator("[data-creator-metadata-warning]")).toBeVisible();
  await expect(current.locator("[data-creator-metadata-warning]")).toContainText("位置情報が含まれる可能性");
  await output.locator('input[type="file"]').setInputFiles(file("opaque.gif", Buffer.from("GIF89a")));
  await expect(output.locator("[data-creator-metadata-warning]")).toBeVisible();
  await expect(output.locator("[data-creator-metadata-warning]")).toContainText("確認しきれ");
  await original.locator('input[type="file"]').setInputFiles(file("benign.jpg", Buffer.from([255,216,255,217])));
  await expect(original.locator("[data-creator-metadata-warning]")).toBeHidden();
  await expect(current.locator("[data-creator-metadata-warning]")).toBeVisible();
  await current.locator("[data-creator-file-clear]").click();
  await expect(current.locator("[data-creator-metadata-warning]")).toBeHidden();
  await expect(output.locator("[data-creator-metadata-warning]")).toBeVisible();
  await expect(page).toHaveURL(/\/projects\/reviews\/import$/u);
});

test("compressed XMP warns as unchecked and derived upload keeps a warning target", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/reviews/import`);
  await page.locator('[name="original_image"]').setInputFiles(file("xmp.png", pngCompressedXmp()));
  await expect(page.locator("[data-creator-file]").first().locator("[data-creator-metadata-warning]")).toContainText("確認しきれ");
  await page.goto(`${app.origin}/projects/complete/creator-sessions/sample/derive`);
  await page.locator('[name="ai_output"]').setInputFiles(file("xmp.png", pngCompressedXmp()));
  await expect(page.locator("[data-creator-metadata-warning]")).toContainText("確認しきれ");
});

test("tutorial PNG uploads finish metadata preflight without location warnings", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/reviews/import`);
  for (const [name, image] of [["original_image", original], ["current_image", current], ["ai_output", output]]) {
    await page.locator(`[name="${name}"]`).setInputFiles(image);
  }
  await waitForCreatorUploadReady(page);
  for (const field of await page.locator("[data-creator-file]").all()) {
    await expect(field.locator("[data-creator-metadata-warning]")).toBeHidden();
  }
});

test("a pending metadata preflight disables the proposal button and says why until every check ends", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/reviews/import`);
  await page.locator('[name="session"]').fill("delayed-metadata"); await page.locator('[name="creator_name"]').fill("Creator"); await page.locator('[name="subject_label"]').fill("Subject");
  await page.evaluate(() => {
    window.releaseMetadataReads = [];
    const slice = File.prototype.slice;
    File.prototype.slice = function (...args) {
      const blob = slice.apply(this, args);
      if (args.length !== 2 || args[0] !== 0 || args[1] !== Math.min(this.size, 64 * 1024)) return blob;
      return { arrayBuffer: () => new Promise(resolve => {
        window.releaseMetadataReads.push(async () => resolve(await blob.arrayBuffer()));
      }) };
    };
  });
  let posts=0; page.on("request", request=>{if(request.method()==="POST"&&request.url().includes("creator-sessions"))posts++;});
  for (const name of ["original_image","current_image","ai_output"]) await page.locator(`[name="${name}"]`).setInputFiles(file(`${name}.jpg`,jpeg(true)));
  await expect.poll(() => page.evaluate(() => window.releaseMetadataReads.length)).toBe(3);
  const submit = page.getByRole("button", { name: "提案を作成" });
  const status = page.locator("form[data-synapse-creator-upload] [data-creator-check-status]");
  const checking = "位置情報を確認しています。検査が終わってから送信してください。";
  await expect(submit).toBeDisabled();
  await expect(status).toBeVisible();
  await expect(status).toHaveText(checking);
  await expect(status).toHaveAttribute("role", "status");
  await expect(page.locator('[name="ai_output"]')).toHaveAttribute("aria-invalid", "true");
  // Implicit submission from a text field cannot bypass the pending check.
  await page.locator('[name="subject_label"]').press("Enter");
  await page.evaluate(async () => { await window.releaseMetadataReads[0](); });
  await expect(page.locator('[name="original_image"]')).toHaveAttribute("aria-invalid", "false");
  await expect(submit).toBeDisabled();
  await expect(status).toHaveText(checking);
  await page.evaluate(async () => { await Promise.all(window.releaseMetadataReads.slice(1).map(release => release())); });
  await expect(page.locator('[name="ai_output"]')).toHaveAttribute("aria-invalid", "false");
  await expect(submit).toBeEnabled();
  await expect(status).toBeHidden();
  expect(posts).toBe(0);
  await submit.click();
  await page.waitForURL("**/creator-sessions/delayed-metadata"); expect(posts).toBe(1);
});

// Hold each selected JPEG's first metadata read until the test settles it.
async function holdMetadataReads(page) {
  await page.evaluate(() => {
    window.metadataReads = [];
    const slice = File.prototype.slice;
    File.prototype.slice = function (...args) {
      const blob = slice.apply(this, args);
      if (args.length !== 2 || args[0] !== 0 || args[1] !== Math.min(this.size, 64 * 1024)) return blob;
      return { arrayBuffer: () => new Promise((resolve, reject) => {
        window.metadataReads.push({ release: async () => resolve(await blob.arrayBuffer()), fail: () => reject(new Error("held read failed")) });
      }) };
    };
  });
}
const heldReads = (page) => page.evaluate(() => window.metadataReads.length);
const uploadForm = (page) => page.locator("form[data-synapse-creator-upload]");
const uploadSubmit = (page) => uploadForm(page).locator("[data-synapse-submit]");
const checkStatus = (page) => uploadForm(page).locator("[data-creator-check-status]");
const checkingMessage = "位置情報を確認しています。検査が終わってから送信してください。";
async function expectChecking(page) {
  await expect(uploadSubmit(page)).toBeDisabled();
  await expect(checkStatus(page)).toHaveText(checkingMessage);
}
async function expectReady(page) {
  await expect(uploadSubmit(page)).toBeEnabled();
  await expect(checkStatus(page)).toBeHidden();
}

test("clearing, replacing, or resetting a file while its check is pending never leaves the button disabled", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/reviews/import`);
  await holdMetadataReads(page);
  const input = page.locator('[name="original_image"]');

  await input.setInputFiles(file("cleared.jpg", jpeg(false)));
  await expect.poll(() => heldReads(page)).toBe(1);
  await expectChecking(page);
  await page.getByRole("button", { name: "Original画像の選択を解除", exact: true }).click();
  await expectReady(page);

  await input.setInputFiles(file("replaced.jpg", jpeg(false)));
  await expect.poll(() => heldReads(page)).toBe(2);
  await expectChecking(page);
  await uploadSubmit(page).evaluate((button) => {
    window.submitToggles = 0;
    new MutationObserver((records) => { window.submitToggles += records.length; }).observe(button, { attributes: true, attributeFilter: ["disabled"] });
  });
  await input.setInputFiles(file("replacement.jpg", jpeg(false)));
  await expect.poll(() => heldReads(page)).toBe(3);
  // The superseded check ending does not end the replacement's check.
  await page.evaluate(async () => { await window.metadataReads[1].release(); });
  await expect(page.locator("[data-creator-file]").first().locator("[data-creator-file-info]")).toContainText("replacement.jpg");
  await expectChecking(page);
  // A replacement keeps the button disabled throughout instead of flickering.
  expect(await page.evaluate(() => window.submitToggles)).toBe(0);
  await page.evaluate(async () => { await window.metadataReads[2].release(); });
  await expectReady(page);

  await input.setInputFiles(file("reset.jpg", jpeg(false)));
  await expect.poll(() => heldReads(page)).toBe(4);
  await expectChecking(page);
  await uploadForm(page).evaluate((form) => form.reset());
  await expectReady(page);
  await expect(page.locator("[data-creator-file-summary]")).toContainText("0 / 3");
});

test("a failed metadata read ends the pending state, and a check keeps a disabled state it did not set", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/reviews/import`);
  await holdMetadataReads(page);
  await page.locator('[name="original_image"]').setInputFiles(file("unreadable.jpg", jpeg(false)));
  await expect.poll(() => heldReads(page)).toBe(1);
  await expectChecking(page);
  await page.evaluate(() => window.metadataReads[0].fail());
  await expectReady(page);
  await expect(page.locator('[name="original_image"]')).toHaveAttribute("aria-invalid", "false");
  await expect(page.locator("[data-creator-file]").first().locator("[data-creator-metadata-warning]")).toContainText("確認しきれ");

  await uploadSubmit(page).evaluate((button) => { button.disabled = true; });
  await page.locator('[name="current_image"]').setInputFiles(file("current.jpg", jpeg(false)));
  await expect.poll(() => heldReads(page)).toBe(2);
  await expect(checkStatus(page)).toHaveText(checkingMessage);
  await page.evaluate(async () => { await window.metadataReads[1].release(); });
  await expect(page.locator('[name="current_image"]')).toHaveAttribute("aria-invalid", "false");
  await expect(checkStatus(page)).toBeHidden();
  await expect(uploadSubmit(page)).toBeDisabled();
});

test("a submission error stays visible while a replaced file is checked, and the input is kept", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/reviews/import`);
  await page.locator('[name="session"]').fill("offline-import");
  await page.locator('[name="creator_name"]').fill("Offline creator");
  await page.locator('[name="subject_label"]').fill("Offline subject");
  for (const [name, image] of [["original_image", original], ["current_image", current], ["ai_output", output]]) {
    await page.locator(`[name="${name}"]`).setInputFiles(image);
  }
  await waitForCreatorUploadReady(page);
  await page.route("**/api/v1/projects/reviews/creator-sessions", (route) => route.abort("connectionrefused"));
  await uploadSubmit(page).click();
  const failure = "SynapseGit Localに接続できません。サーバーが動いているか確認し、操作が反映されたかどうかを確かめてから、もう一度実行してください。入力した内容はこの画面に残っています。";
  const formStatus = uploadForm(page).locator("[data-synapse-status]");
  await expect(formStatus).toHaveText(failure);
  await expect(formStatus).toHaveAttribute("data-tone", "error");
  await expect(page.locator('[name="creator_name"]')).toHaveValue("Offline creator");
  await expect(page.locator("[data-creator-file-summary]")).toContainText("3 / 3");
  await expect(page.locator("[data-creator-preview]:visible")).toHaveCount(3);

  await holdMetadataReads(page);
  await page.locator('[name="ai_output"]').setInputFiles(file("replacement.jpg", jpeg(false)));
  await expect.poll(() => heldReads(page)).toBe(1);
  await expectChecking(page);
  await expect(formStatus).toHaveText(failure);
  await page.evaluate(async () => { await window.metadataReads[0].release(); });
  await expectReady(page);
  await expect(formStatus).toHaveText(failure);
});

test("the derive form disables its button while the new candidate's check is pending", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/complete/creator-sessions/sample/derive`);
  await holdMetadataReads(page);
  await page.locator('[name="ai_output"]').setInputFiles(file("next.jpg", jpeg(false)));
  await expect.poll(() => heldReads(page)).toBe(1);
  await expectChecking(page);
  await page.evaluate(async () => { await window.metadataReads[0].release(); });
  await expectReady(page);
});

inboxTest("an Inbox candidate shows staged location warnings beside its images before a proposal exists", async ({ page, app }) => {
  const candidate = path.join(app.inboxRoot, "located-photo");
  await mkdir(candidate);
  const clean = Buffer.from([255, 216, 255, 217]);
  const files = [["original", jpeg(true)], ["current", clean], ["ai-output", clean]];
  for (const [name, bytes] of files) await writeFile(path.join(candidate, name), bytes);
  await writeFile(path.join(candidate, "manifest.json"), JSON.stringify({ version: "synapsegit-import-inbox-v1", original: { name: "original", size: files[0][1].length }, current: { name: "current", size: clean.length }, ai_output: { name: "ai-output", size: clean.length }, metadata: { subject_label: "Located subject", creator_name: "Script creator" } }));
  let proposals = 0;
  page.on("request", request => { if (request.method() === "POST" && request.url().endsWith("/creator-sessions")) proposals++; });
  await page.goto(`${app.origin}/projects/pending/import`);
  await page.getByRole("button", { name: "確認する" }).click();
  const figures = page.locator("[data-import-inbox-images] figure");
  await expect(figures).toHaveCount(3);
  await expect(figures.nth(0).locator("[data-creator-metadata-warning]")).toContainText("位置情報が含まれる可能性");
  await expect(page.locator("[data-import-inbox-images] [data-creator-metadata-warning]")).toHaveCount(1);
  expect(proposals).toBe(0);
});
