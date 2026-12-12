import AxeBuilder from "@axe-core/playwright";
import { mkdir, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { isolatedTest as test, expect, original, current, output, waitForCreatorUploadReady } from "./fixtures.mjs";

const cards = (page) => page.locator("[data-candidate]");
const compareLink = (page, count) => page.getByRole("link", { name: `同じOriginal／Currentの候補${count}件を並べて比較`, exact: true });

async function expectNoAxeViolations(page) {
  const results = await new AxeBuilder({ page }).include("#main").withTags(["wcag2a", "wcag2aa", "wcag21aa"]).analyze();
  expect(results.violations).toEqual([]);
}

test("candidates sharing Original and Current are compared side by side and each is decided on its own page", async ({ page, app }, testInfo) => {
  test.setTimeout(120_000);
  const broken = testInfo.outputPath("broken-candidate.png");
  await mkdir(path.dirname(broken), { recursive: true });
  // A PNG signature with no image data: the server serves it inline and the
  // browser cannot decode it.
  await writeFile(broken, Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, 0]));
  const project = app.projectPath("reviews");
  const record = (session, currentImage, aiOutput, decision) => app.cli(
    "creator-run", project, session, original, currentImage, aiOutput,
    "--subject", `候補の壁画 ${session}`, "--creator", "Browser tester",
    "--decision", decision, "--rationale", "Candidate fixture",
  );
  record("candidate-a", current, output, "defer");
  record("candidate-b", current, original, "reject");
  record("candidate-c", current, broken, "defer");
  // Same Original, different Current: never grouped with the three above.
  record("other-current", output, current, "defer");

  await page.goto(`${app.origin}/projects/reviews/creator-sessions/other-current`);
  await expect(page.getByRole("heading", { name: "other-current", level: 1 })).toBeVisible();
  await expect(page.locator("[data-candidates-link]")).toHaveCount(0);

  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`${app.origin}/projects/reviews/creator-sessions/candidate-a`);
  await compareLink(page, 3).focus();
  await page.keyboard.press("Enter");
  await page.waitForURL("**/creator-sessions/candidate-a/candidates");
  await expect(page.getByRole("heading", { name: "候補を並べて比較", level: 1 })).toBeVisible();
  await expect(page.locator("[data-candidates-unverified]")).toContainText("この選び方は検証していません。");
  // On a 1440×900 first screen the first candidate's image sits beside the
  // references at the same width, before any scrolling. Measure only after
  // the first row has decoded, so loading cannot change the layout.
  for (const image of [
    page.locator('[data-reference="Original"] img'),
    page.locator('[data-reference="Current"] img'),
    cards(page).first().locator("img"),
  ]) {
    await expect(image).toHaveAttribute("src", /^blob:/u);
    await expect.poll(() => image.evaluate((node) => node.complete && node.naturalWidth > 0)).toBe(true);
  }
  expect(await page.evaluate(() => window.scrollY)).toBe(0);
  const firstPreview = await cards(page).first().locator(".media-card__preview").boundingBox();
  const referencePreview = await page.locator('[data-reference="Current"] .media-card__preview').boundingBox();
  expect(firstPreview.y + firstPreview.height).toBeLessThanOrEqual(900);
  expect(Math.abs(firstPreview.width - referencePreview.width)).toBeLessThan(1);
  await expect(page.locator("[data-candidate-limits]")).toContainText("最大200件");
  await expect(cards(page)).toHaveCount(3);
  expect(await cards(page).evaluateAll((nodes) => nodes.map((node) => node.dataset.candidate))).toEqual(
    expect.arrayContaining(["candidate-a", "candidate-b", "candidate-c"]),
  );
  await expect(cards(page).first()).toHaveAttribute("data-candidate", "candidate-a");
  await expect(cards(page).first()).toContainText("開いたセッション");
  await expect(page.locator("#main")).not.toContainText("other-current");
  await expect(cards(page).filter({ hasText: "candidate-b" })).toContainText("不採用");

  // Shared references load once; each candidate's AI output loads from its
  // own session. A candidate whose output cannot be decoded shows its own
  // message and leaves the others readable.
  for (const image of await page.locator("img[data-synapse-image]").all()) {
    await image.scrollIntoViewIfNeeded();
    const session = await image.evaluate((node) => node.closest("[data-candidate]")?.dataset.candidate);
    if (session === "candidate-c") {
      await expect(image.locator("xpath=ancestor::figure").locator("[data-synapse-image-status]"))
        .toHaveText("画像を表示できません。画像データが破損しているか、ブラウザーが対応していません。");
      continue;
    }
    await expect(image).toHaveAttribute("src", /^blob:/u);
    await expect.poll(() => image.evaluate((node) => node.complete && node.naturalWidth > 0)).toBe(true);
  }
  await expect(page.getByRole("img", { name: "candidate-bのAI output", exact: true })).toBeVisible();
  // Only the failure is announced, naming the image; successful loads are not.
  await expect(page.locator("[data-synapse-image-failures]")).toHaveText(
    "candidate-cのAI output: 画像を表示できません。画像データが破損しているか、ブラウザーが対応していません。",
  );
  await expect(page.locator('[role="status"]')).toHaveCount(1);
  await expect(page.getByRole("img", { name: "candidate-aに記録されたOriginal", exact: true })).toBeVisible();
  await expectNoAxeViolations(page);
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.screenshot({ path: testInfo.outputPath("candidate-comparison-1440x900.png") });
  await page.screenshot({ path: testInfo.outputPath("candidate-comparison.png"), fullPage: true });

  await page.setViewportSize({ width: 375, height: 900 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  const [first, second] = await cards(page).evaluateAll((nodes) => nodes.slice(0, 2).map((node) => node.getBoundingClientRect().top));
  expect(second).toBeGreaterThan(first);
  await expectNoAxeViolations(page);
  await page.screenshot({ path: testInfo.outputPath("candidate-comparison-narrow.png"), fullPage: true });
  await page.setViewportSize({ width: 1440, height: 1000 });

  // A new candidate made from the same references joins the group while it
  // awaits review, and its decision is recorded on its own session page.
  await page.goto(`${app.origin}/projects/reviews/creator-sessions/candidate-a/derive`);
  await page.locator('[name="session"]').fill("candidate-d");
  await page.locator('[name="ai_output"]').setInputFiles(output);
  await waitForCreatorUploadReady(page);
  await page.getByRole("button", { name: "参照画像を引き継いで提案を作成", exact: true }).click();
  await page.waitForURL("**/creator-sessions/candidate-d");
  // The session list shows the waiting review's state alone, with no
  // "unavailable" decision or time, and the state filter still finds it.
  await page.goto(`${app.origin}/projects/reviews`);
  const waitingRow = page.locator("[data-creator-session-row]").filter({ has: page.getByRole("link", { name: "candidate-d", exact: true }) });
  await expect(waitingRow).toHaveAttribute("data-state", "pending");
  await expect(waitingRow.locator("td").nth(0)).toHaveText("レビュー待ち");
  await expect(waitingRow.locator("td").nth(1)).toHaveText("—");
  await expect(waitingRow).not.toContainText("取得できません");
  await page.getByLabel("状態・判断で絞り込む").selectOption("pending");
  await expect(page.locator("[data-creator-session-row]:visible")).toHaveCount(1);
  await page.goto(`${app.origin}/projects/reviews/creator-sessions/candidate-d`);
  await compareLink(page, 4).click();
  await page.waitForURL("**/creator-sessions/candidate-d/candidates");
  await expect(cards(page)).toHaveCount(4);
  await expect(cards(page).first()).toHaveAttribute("data-candidate", "candidate-d");
  // An undecided candidate shows its state alone: no "unavailable" decision
  // and no time row before a decision exists.
  await expect(cards(page).first().locator("[data-candidate-state]")).toHaveText("レビュー待ち");
  await expect(cards(page).first().locator("[data-candidate-time]")).toHaveCount(0);
  await expect(cards(page).first()).not.toContainText("取得できません");
  await expect(page.locator("form")).toHaveCount(0);

  await cards(page).first().getByRole("link", { name: "candidate-d", exact: true }).click();
  await page.waitForURL("**/creator-sessions/candidate-d");
  page.once("dialog", (dialog) => dialog.accept());
  const decided = page.waitForEvent("framenavigated", { predicate: (frame) => frame === page.mainFrame() });
  await page.getByRole("button", { name: "採用", exact: true }).click();
  await decided;
  await page.waitForLoadState("domcontentloaded");
  await expect(page.getByRole("heading", { name: "記録した判断", exact: true })).toBeVisible();
  await compareLink(page, 4).click();
  await expect(cards(page).first()).toHaveAttribute("data-candidate", "candidate-d");
  await expect(cards(page).first().locator("[data-candidate-state]")).toHaveText("完了 採用");
  await expect(cards(page).first().locator("[data-candidate-time]")).toContainText("判断を記録した時刻");
});

test("each image that cannot be shown is announced once, naming it", async ({ page, app }, testInfo) => {
  const directory = testInfo.outputPath("problem-images");
  await mkdir(directory, { recursive: true });
  const broken = path.join(directory, "broken.png");
  const opaque = path.join(directory, "opaque.bin");
  await writeFile(broken, Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, 0]));
  await writeFile(opaque, "opaque attachment, not an image");
  const project = app.projectPath("reviews");
  for (const [session, aiOutput] of [["problem-broken", broken], ["problem-opaque", opaque], ["problem-fine", output]]) {
    app.cli("creator-run", project, session, original, current, aiOutput,
      "--subject", "Problem images", "--creator", "Browser tester", "--decision", "defer");
  }
  await page.goto(`${app.origin}/projects/reviews/creator-sessions/problem-fine/candidates`);
  for (const image of await page.locator("img[data-synapse-image]").all()) await image.scrollIntoViewIfNeeded();
  const region = page.locator("[data-synapse-image-failures]");
  await expect(region).toHaveAttribute("aria-atomic", "false");
  await expect(region).toHaveAttribute("aria-relevant", "additions");
  // One line per problem: a decode failure (error) and a download-only file
  // (warning, reported outside the fetch failure path). Loads are silent.
  await expect(region.locator("p")).toHaveCount(2);
  expect((await region.locator("p").allTextContents()).sort()).toEqual([
    "problem-brokenのAI output: 画像を表示できません。画像データが破損しているか、ブラウザーが対応していません。",
    "problem-opaqueのAI output: この画面では表示できない形式です。確認済みの元ファイルをダウンロードして確認してください。",
  ]);
  await expect(cards(page).filter({ hasText: "problem-opaque" }).getByRole("link", { name: "確認済みの元ファイルをダウンロード", exact: true })).toBeVisible();
  await expect(cards(page).filter({ hasText: "problem-fine" }).locator("img")).toHaveAttribute("src", /^blob:/u);
});

test("long session names and subjects wrap inside cards and the breadcrumb on a narrow screen", async ({ page, app }) => {
  // The longest valid session name and a subject with no break opportunity.
  const longName = `l${"o".repeat(62)}g`;
  const longSubject = `Subject${"x".repeat(240)}`;
  const project = app.projectPath("reviews");
  for (const [session, aiOutput] of [[longName, output], ["short-name", original]]) {
    app.cli("creator-run", project, session, original, current, aiOutput,
      "--subject", longSubject, "--creator", "Browser tester", "--decision", "defer");
  }
  await page.setViewportSize({ width: 375, height: 900 });
  await page.goto(`${app.origin}/projects/reviews/creator-sessions/${longName}/candidates`);
  await expect(cards(page)).toHaveCount(2);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  // Cards hide overflow, so check each text box itself rather than the page.
  const clipped = await page.locator(".candidate-breadcrumbs li, [data-candidate] h3, [data-candidate] [data-candidate-subject]").evaluateAll(
    (nodes) => nodes.filter((node) => node.scrollWidth > node.clientWidth + 1).map((node) => node.textContent.slice(0, 24)),
  );
  expect(clipped).toEqual([]);
  await expect(page.getByRole("link", { name: longName, exact: true }).first()).toBeVisible();
  await expectNoAxeViolations(page);

  // The session-page link, longest in English, wraps instead of overflowing.
  await page.goto(`${app.origin}/projects/reviews/creator-sessions/short-name?lang=en`);
  const link = page.getByRole("link", { name: "Compare 2 candidates with the same Original and Current", exact: true });
  await expect(link).toBeVisible();
  expect(await link.evaluate((node) => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);

  // With its head Commit gone, the long-named session's references cannot be
  // read: the page shows only the warning, with the name wrapped, and no image.
  const head = app.cli("refs", project).split("\n").find((line) => line.startsWith(`decision/creator/${longName}\t`)).split("\t")[1];
  const [kind, , , digest] = head.split(":");
  await rm(path.join(project, "cas/objects", kind, digest.slice(0, 2), digest.slice(2)));
  await page.goto(`${app.origin}/projects/reviews/creator-sessions/${longName}/candidates?lang=ja`);
  const notice = page.locator("[data-candidate-references-unavailable]");
  await expect(notice).toBeVisible();
  await expect(page.locator("img[data-synapse-image]")).toHaveCount(0);
  expect(await notice.evaluate((node) => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  await expectNoAxeViolations(page);
});

test("AI outputs load only as they come into view, and the page reads in English and without JavaScript", async ({ browser, app }) => {
  const project = app.projectPath("reviews");
  for (const [session, aiOutput] of [["english-a", output], ["english-b", original]]) {
    app.cli("creator-run", project, session, original, current, aiOutput,
      "--subject", "Candidate mural", "--creator", "Browser tester", "--decision", "defer");
  }
  const english = await browser.newContext({ locale: "en-US" });
  try {
    const page = await english.newPage();
    await page.setViewportSize({ width: 375, height: 800 });
    const imageReads = [];
    page.on("request", (request) => { if (request.url().includes("/images/")) imageReads.push(new URL(request.url()).pathname); });
    await page.goto(`${app.origin}/projects/reviews/creator-sessions/english-b?lang=en`);
    await page.getByRole("link", { name: "Compare 2 candidates with the same Original and Current", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Compare candidates", level: 1 })).toBeVisible();
    await expect(page.locator("[data-candidates-unverified]")).toContainText("That choice is not verified.");
    // On a narrow screen the last card is far below the fold: its verified
    // read starts only when it is scrolled near the viewport.
    const originalImage = page.getByRole("img", { name: "Original recorded in english-b", exact: true });
    await expect(originalImage).toHaveAttribute("src", /^blob:/u);
    const lastOutput = page.getByRole("img", { name: "AI output of english-a", exact: true });
    const lastPath = "/api/v1/projects/reviews/creator-sessions/english-a/images/ai-output";
    expect(imageReads).not.toContain(lastPath);
    await expect(lastOutput).not.toHaveAttribute("src", /./u);
    await lastOutput.scrollIntoViewIfNeeded();
    await expect(lastOutput).toHaveAttribute("src", /^blob:/u);
    expect(imageReads).toContain(lastPath);
    await expectNoAxeViolations(page);
  } finally {
    await english.close();
  }
  const noScript = await browser.newContext({ javaScriptEnabled: false });
  try {
    const page = await noScript.newPage();
    await page.goto(`${app.origin}/projects/reviews/creator-sessions/english-a/candidates`);
    await expect(cards(page)).toHaveCount(2);
    await expect(page.locator("[data-candidates-unverified]")).toBeVisible();
    await page.getByRole("link", { name: "english-b", exact: true }).click();
    await expect(page.getByRole("heading", { name: "english-b", level: 1 })).toBeVisible();
  } finally {
    await noScript.close();
  }
});
