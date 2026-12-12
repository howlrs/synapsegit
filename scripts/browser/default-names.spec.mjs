import AxeBuilder from "@axe-core/playwright";
import { isolatedTest, archiveTest, expect, original, current, output, waitForCreatorUploadReady } from "./fixtures.mjs";

const DEFAULT_HINT = "提案された名前は、この端末の日付をもとに作られ、このページを開いた時点で使われていなかった名前です。変更できます。";
const USED_SESSION = "同じ名前のセッションが既にあります。新しい名前を指定してください。";
const USED_ARCHIVE = "同じ名前のアーカイブが既にあります。新しい名前を指定してください。";
const DAY_MS = 86_400_000;
// The calendar date in `timeZone` (the host's zone, which Chromium also uses,
// when omitted), computed here rather than by the page under test.
const dateIn = (timeZone, at = new Date()) =>
  new Intl.DateTimeFormat("en-CA", { timeZone, year: "numeric", month: "2-digit", day: "2-digit" }).format(at);
// Read a date-based value and accept the date from either side of the read,
// so a run that crosses midnight does not fail.
async function readDated(read, timeZone = undefined) {
  const before = dateIn(timeZone);
  const value = await read();
  return { value, dates: [...new Set([before, dateIn(timeZone)])] };
}
const expectDated = ({ value, dates }, make) => expect(dates.map(make)).toContain(value);
const uploadForm = (page) => page.locator("form[data-synapse-creator-upload]");
const exportForm = (page) => page.locator('form[data-confirm-maintenance="archive-export"]');

async function fillImportDetails(page) {
  await page.getByLabel("作成者名", { exact: true }).fill("Default name tester");
  await page.getByLabel("対象名", { exact: true }).fill("Default name fixture");
  await page.getByLabel("Original画像", { exact: true }).setInputFiles(original);
  await page.getByLabel("Current画像", { exact: true }).setInputFiles(current);
  await page.getByLabel("AI output（外部で作成）", { exact: true }).setInputFiles(output);
  await waitForCreatorUploadReady(page);
}

async function importWithSuggestedName(page, app) {
  await page.goto(`${app.origin}/projects/pending/import`);
  const name = await page.getByLabel("新しいセッション名", { exact: true }).inputValue();
  await fillImportDetails(page);
  await page.getByRole("button", { name: "提案を作成", exact: true }).click();
  await page.waitForURL(`**/creator-sessions/${name}`);
  return name;
}

isolatedTest("the import form submits its suggested session name and then suggests the next unused one", async ({ page, app }) => {
  const session = page.getByLabel("新しいセッション名", { exact: true });
  const initial = await readDated(async () => {
    await page.goto(`${app.origin}/projects/pending/import`);
    return session.inputValue();
  });
  expectDated(initial, (date) => `session-${date}-1`);
  await expect(page.getByText(DEFAULT_HINT, { exact: true })).toBeVisible();
  await expect(session).not.toHaveAttribute("placeholder");

  const first = await readDated(() => importWithSuggestedName(page, app));
  expectDated(first, (date) => `session-${date}-1`);
  const second = await readDated(() => importWithSuggestedName(page, app));
  // The same day continues at -2; a new day starts again at -1.
  expectDated(second, (date) => (first.dates.includes(date) ? `session-${date}-2` : `session-${date}-1`));

  // With every other field ready, only the listed-name check can stop the
  // request: no POST is sent until the name alone is changed.
  await page.goto(`${app.origin}/projects/pending/import`);
  const posts = [];
  page.on("request", (request) => { if (request.method() === "POST") posts.push(request.url()); });
  await fillImportDetails(page);
  const notice = uploadForm(page).locator("[data-creator-session-exists]");
  await expect(notice).toBeHidden();
  await session.fill(first.value);
  await expect(notice).toHaveText(USED_SESSION);
  await expect(session).toHaveAttribute("aria-invalid", "true");
  expect((await new AxeBuilder({ page }).include("#main").withTags(["wcag2a", "wcag2aa", "wcag21aa"]).analyze()).violations).toEqual([]);
  await page.getByRole("button", { name: "提案を作成", exact: true }).click();
  expect(await session.evaluate((input) => input.validationMessage)).toBe(USED_SESSION);
  await expect(page).toHaveURL(`${app.origin}/projects/pending/import`);
  expect(posts).toEqual([]);
  const retake = `${first.value}-retake`;
  await session.fill(retake);
  await expect(notice).toBeHidden();
  await expect(session).not.toHaveAttribute("aria-invalid");
  expect(await session.evaluate((input) => input.validationMessage)).toBe("");
  await page.getByRole("button", { name: "提案を作成", exact: true }).click();
  await page.waitForURL(`**/creator-sessions/${retake}`);
  expect(posts).toHaveLength(1);
});

isolatedTest("a page restored after an import flags the session name the server created", async ({ page, app }) => {
  await page.goto(`${app.origin}/projects/pending/import`);
  const session = page.getByLabel("新しいセッション名", { exact: true });
  const notice = uploadForm(page).locator("[data-creator-session-exists]");
  await session.fill("edited-after-submit");
  await uploadForm(page).evaluate((form) => form.dispatchEvent(new CustomEvent("synapse:api-success", {
    bubbles: true,
    detail: { data: { session: "created-by-server" } },
  })));
  await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true })));
  await expect(notice).toBeHidden();
  await session.fill("created-by-server");
  await expect(notice).toHaveText(USED_SESSION);
});

archiveTest("suggested names follow the device's date, never the server's UTC date alone", async ({ browser, app }) => {
  // Pago Pago (UTC−11) is a day behind UTC before 11:00 UTC; Kiritimati
  // (UTC+14) is a day ahead from 10:00 UTC to midnight. The cut at 10:00
  // keeps an hour's margin on the Pago Pago side.
  const timezoneId = new Date().getUTCHours() < 10 ? "Pacific/Pago_Pago" : "Pacific/Kiritimati";
  const names = async (zone) => {
    const context = await browser.newContext({ locale: "ja-JP", timezoneId: zone });
    const page = await context.newPage();
    try {
      const session = await readDated(async () => {
        await page.goto(`${app.origin}/projects/pending/import`);
        return page.getByLabel("新しいセッション名", { exact: true }).inputValue();
      }, zone);
      const archive = await readDated(async () => {
        await page.goto(`${app.origin}/projects/complete/maintenance`);
        return exportForm(page).getByLabel("アーカイブ名", { exact: true }).inputValue();
      }, zone);
      return { session, archive };
    } finally {
      await context.close();
    }
  };

  expect(dateIn(timezoneId)).not.toBe(dateIn("UTC"));
  for (const zone of ["UTC", timezoneId]) {
    const { session, archive } = await names(zone);
    expectDated(session, (date) => `session-${date}-1`);
    expectDated(archive, (date) => `complete-${date}`);
  }

  // A device date outside the server's three days keeps the UTC suggestion.
  const context = await browser.newContext({ locale: "ja-JP", timezoneId: "UTC" });
  try {
    await context.clock.setFixedTime(Date.now() + 3 * DAY_MS);
    const page = await context.newPage();
    const kept = await readDated(async () => {
      await page.goto(`${app.origin}/projects/pending/import`);
      return page.getByLabel("新しいセッション名", { exact: true }).inputValue();
    }, "UTC");
    expectDated(kept, (date) => `session-${date}-1`);
  } finally {
    await context.close();
  }
});

archiveTest("the archive export form submits its suggested name, then flags a taken one, and the restore form stays empty", async ({ page, app }) => {
  const name = exportForm(page).getByLabel("アーカイブ名", { exact: true });
  const suggested = await readDated(async () => {
    await page.goto(`${app.origin}/projects/complete/maintenance`);
    return name.inputValue();
  });
  expectDated(suggested, (date) => `complete-${date}`);
  const first = suggested.value;
  await expect(exportForm(page).getByText(DEFAULT_HINT, { exact: true })).toBeVisible();
  await expect(page.locator("main")).not.toContainText("nightly-2026-08-26");

  await exportForm(page).locator('[name="confirm_project_key"]').fill("complete");
  page.once("dialog", (dialog) => dialog.accept());
  await exportForm(page).getByRole("button", { name: "アーカイブを作成", exact: true }).click();
  await page.waitForURL("**/#archives-heading");
  await expect(page.locator("section").filter({ has: page.locator("#archives-heading") })).toContainText(first);

  const next = await readDated(async () => {
    await page.goto(`${app.origin}/projects/complete/maintenance`);
    return name.inputValue();
  });
  // The same day continues at -2; a new day starts again without a suffix.
  expectDated(next, (date) => (suggested.dates.includes(date) ? `complete-${date}-2` : `complete-${date}`));

  // The server still refuses a taken name, and the form says why.
  await name.fill(first);
  await exportForm(page).locator('[name="confirm_project_key"]').fill("complete");
  page.once("dialog", (dialog) => dialog.accept());
  await exportForm(page).getByRole("button", { name: "アーカイブを作成", exact: true }).click();
  await expect(exportForm(page).locator("[data-synapse-status]")).toHaveText(USED_ARCHIVE);
  await expect(page).toHaveURL(`${app.origin}/projects/complete/maintenance`);

  await page.goto(`${app.origin}/projects/restore/maintenance`);
  const restoreName = page.locator('form[data-archive-restore="true"] [name="archive_name"]');
  await expect(restoreName).toHaveValue("");
  await expect(restoreName).not.toHaveAttribute("placeholder");
});
