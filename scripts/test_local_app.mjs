#!/usr/bin/env node

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const ORIGIN = "http://127.0.0.1:43123";

class FakeMetaElement {
  constructor(content) {
    this.content = content;
  }
}

class FakeElement {
  constructor() {
    this.attributes = new Map();
    this.dataset = {};
    this.hidden = false;
    this.textContent = "";
  }

  getAttribute(name) {
    return this.attributes.get(name) ?? null;
  }

  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }
}

class FakeForm extends FakeElement {
  constructor({ action, fields, dataset = {} }) {
    super();
    this.action = action;
    this.method = "post";
    this.fields = fields;
    this.elements = { namedItem: () => null };
    this.dataset = dataset;
    this.status = new FakeElement();
    this.hidden = true;
    this.listeners = new Map();
    this.controls = [];
  }

  addEventListener(name, listener) {
    this.listeners.set(name, listener);
  }

  dispatchEvent() {
    return true;
  }

  querySelector(selector) {
    return selector === "[data-synapse-status]" ? this.status : null;
  }

  querySelectorAll(selector) {
    if (selector === "[data-synapse-submit]") {
      return this.controls.filter((control) => control.getAttribute("data-synapse-submit") !== null);
    }
    if (selector === "input, button, select, textarea") return this.controls;
    return [];
  }

  reportValidity() {
    return true;
  }
}

class FakeButton extends FakeElement {
  constructor(form, { action = `${ORIGIN}/projects/demo`, explicitAction = false } = {}) {
    super();
    this.form = form;
    this.formAction = action;
    this.formMethod = "";
    this.name = "";
    this.value = "";
    this.disabled = false;
    if (explicitAction) this.setAttribute("formaction", action);
    form.controls.push(this);
  }

  hasAttribute(name) {
    return this.attributes.has(name);
  }
}

class FakeAnchor extends FakeElement {}

class FakeFormData {
  constructor(form) {
    this.entries = [...form.fields];
  }

  append(name, value) {
    this.entries.push([name, value]);
  }

  get(name) {
    return this.entries.find(([field]) => field === name)?.[1] ?? null;
  }

  [Symbol.iterator]() {
    return this.entries[Symbol.iterator]();
  }
}

globalThis.HTMLMetaElement = FakeMetaElement;
globalThis.HTMLElement = FakeElement;
globalThis.HTMLFormElement = FakeForm;
globalThis.HTMLButtonElement = FakeButton;
globalThis.HTMLInputElement = class extends FakeElement {};
globalThis.HTMLAnchorElement = FakeAnchor;
globalThis.FormData = FakeFormData;
globalThis.CustomEvent = class {
  constructor(name, options = {}) {
    this.type = name;
    this.detail = options.detail;
  }
};
globalThis.document = {
  readyState: "loading",
  documentElement: { lang: "en", classList: { add() {} } },
  addEventListener() {},
  querySelector(selector) {
    if (selector === 'meta[name="synapse-api-base"]') return new FakeMetaElement("/api/v1");
    if (selector === 'meta[name="synapse-local-token"]') return new FakeMetaElement("a".repeat(64));
    return null;
  },
};

let confirmPrompt = null;
let confirmationCount = 0;
let fetchCalled = false;
let confirmResult = false;
let locationAssigns = 0;
let locationReloads = 0;
globalThis.window = {
  addEventListener() {},
  confirm(prompt) {
    confirmationCount += 1;
    confirmPrompt = prompt;
    return confirmResult;
  },
  fetch() {
    fetchCalled = true;
    throw new Error("fetch must not run in a cancelled submission test");
  },
  location: {
    origin: ORIGIN,
    assign() {
      locationAssigns += 1;
    },
    reload() {
      locationReloads += 1;
    },
  },
  setTimeout(callback) {
    callback();
    return 1;
  },
};

const {
  LOCAL_MESSAGES,
  LOCAL_MESSAGE_ENTRY_COUNT,
  SUPPORTED_LOCALES,
  SynapseNetworkError,
  apiFetch,
  applyDeviceDateDefaults,
  enhanceApiForms,
  formRequest,
  operationSuccessMessage,
  submitEnhancedForm,
  inspectImageLocationMetadata,
  selectedImageLocationMetadata,
} = await import("../crates/synapse-local-http/assets/app.js");

const exif = (gps) => { const b = new Uint8Array(40); b.set([73,73,42,0,8,0,0,0,1,0]); b[10] = gps ? 0x25 : 0; b[11] = gps ? 0x88 : 1; b[12]=4; b[14]=1; b[18]=32; return b; };
const jpeg = (tiff) => { const b = new Uint8Array(tiff.length + 14); b.set([255,216,255,225,0, tiff.length + 8,69,120,105,102,0,0]); b.set(tiff,12); b.set([255,217],tiff.length+12); return b; };
assert.equal(inspectImageLocationMetadata(jpeg(exif(true))), "gps_found");
assert.equal(inspectImageLocationMetadata(new Uint8Array([255,216,255,217])), "no_gps_found");
assert.equal(inspectImageLocationMetadata(new Uint8Array([71,73,70,56,57,97])), "could_not_check");
assert.equal(inspectImageLocationMetadata(jpeg(exif(true)), true), "could_not_check");
// A JPEG header that ends inside the scan prefix is complete even though the
// image data of a phone photo continues; appended MPF/Motion Photo media is not.
assert.equal(inspectImageLocationMetadata(new Uint8Array([255,216,255,217]), true), "could_not_check");
assert.equal(inspectImageLocationMetadata(new Uint8Array([255,216,255,226,0,6,77,80,70,0,255,217])), "could_not_check");
const motionXmp = new TextEncoder().encode("http://ns.adobe.com/xap/1.0/\0GCamera:MotionPhoto=\"1\"");
assert.equal(inspectImageLocationMetadata(new Uint8Array([255,216,255,225,0,motionXmp.length + 2,...motionXmp,255,217])), "could_not_check");
const scannedJpeg = new Uint8Array([255,216,255,218,0,8,1,1,0,0,63,0,18,255,0,52,255,208,86,255,217]);
assert.equal(inspectImageLocationMetadata(scannedJpeg), "no_gps_found");
assert.equal(await selectedImageLocationMetadata({ size: scannedJpeg.length, slice(start, end) { return new Blob([scannedJpeg.subarray(start, end)]); } }), "no_gps_found");
const jpegTrailer = new Uint8Array(scannedJpeg.length + 1); jpegTrailer.set(scannedJpeg);
assert.equal(inspectImageLocationMetadata(jpegTrailer), "could_not_check");
assert.equal(await selectedImageLocationMetadata({ size: jpegTrailer.length, slice(start, end) { return new Blob([jpegTrailer.subarray(start, end)]); } }), "could_not_check");
const multipleScanJpeg = new Uint8Array([255,216,255,218,0,8,1,1,0,0,63,0,18,255,196,0,2,255,218,0,8,1,1,0,0,63,0,52,255,217]);
assert.equal(inspectImageLocationMetadata(multipleScanJpeg), "no_gps_found");
const largeScannedJpeg = new Uint8Array(4 * 1024 * 1024 + 14); largeScannedJpeg.set([255,216,255,218,0,8,1,1,0,0,63,0]); largeScannedJpeg.set([255,217],largeScannedJpeg.length-2);
assert.equal(inspectImageLocationMetadata(largeScannedJpeg), "no_gps_found");
let largestJpegSlice = 0;
assert.equal(await selectedImageLocationMetadata({ size: largeScannedJpeg.length, slice(start, end) { largestJpegSlice=Math.max(largestJpegSlice,end-start); return new Blob([largeScannedJpeg.subarray(start,end)]); } }), "no_gps_found");
assert.ok(largestJpegSlice <= 64 * 1024, "JPEG preflight reads fixed-size slices");
const subIfd = exif(false); subIfd.set([0x4a,1,4,0,1,0,0,0,40,0,0,0], 10); const gpsIfd = new Uint8Array(80); gpsIfd.set(subIfd); gpsIfd.set([1,0,0x25,0x88,4,0,1,0,0,0,60,0,0,0], 40);
assert.equal(inspectImageLocationMetadata(jpeg(gpsIfd)), "gps_found");
const pngChunk = (type, data) => new Uint8Array([0,0,0,data.length,...new TextEncoder().encode(type),...data,0,0,0,0]);
const compressedXmp = new Uint8Array([...new TextEncoder().encode("XML:com.adobe.xmp"),0,1,0,0,0]);
const pngCompressedXmp = new Uint8Array([137,80,78,71,13,10,26,10,...pngChunk("iTXt", compressedXmp),...pngChunk("IEND", new Uint8Array())]);
assert.equal(inspectImageLocationMetadata(pngCompressedXmp), "could_not_check");
const crc32 = (type, data) => { let value = 0xffffffff; for (const byte of [...new TextEncoder().encode(type), ...data]) { value ^= byte; for (let i = 0; i < 8; i++) value = value & 1 ? (value >>> 1) ^ 0xedb88320 : value >>> 1; } return (~value) >>> 0; };
const validChunk = (type, data) => { const out = new Uint8Array(12 + data.length); new DataView(out.buffer).setUint32(0, data.length); out.set(new TextEncoder().encode(type), 4); out.set(data, 8); new DataView(out.buffer).setUint32(8 + data.length, crc32(type, data)); return out; };
const png = (...chunks) => new Uint8Array([137,80,78,71,13,10,26,10,...validChunk("IHDR", new Uint8Array([0,0,0,1,0,0,0,1,8,2,0,0,0])),...chunks.flatMap(chunk => [...chunk])]);
const plainPng = png(validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(plainPng), "no_gps_found");
assert.equal(inspectImageLocationMetadata(plainPng, true), "could_not_check");
const rawProfilePng = png(validChunk("zTXt", new TextEncoder().encode("Raw profile type exif\0\0x")), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(rawProfilePng), "could_not_check");
const asSelectedFile = (bytes) => ({ size: bytes.length, slice(start, end) { return new Blob([bytes.subarray(start, end)]); } });
const xmpAfterIdat = png(validChunk("IDAT", new Uint8Array(256 * 1024 + 1)), validChunk("iTXt", new TextEncoder().encode("XML:com.adobe.xmp\0\0\0\0\0GPSLongitude")), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(xmpAfterIdat), "gps_found");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(xmpAfterIdat)), "gps_found");
const largeCleanPng = png(validChunk("IDAT", new Uint8Array(256 * 1024 + 1)), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(largeCleanPng), "no_gps_found");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(largeCleanPng)), "no_gps_found");
const tooMuchPngMetadata = png(validChunk("tEXt", new Uint8Array(256 * 1024 + 1)), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(tooMuchPngMetadata), "could_not_check");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(tooMuchPngMetadata)), "could_not_check");
const trailingPng = new Uint8Array(plainPng.length + 1); trailingPng.set(plainPng);
assert.equal(inspectImageLocationMetadata(trailingPng), "could_not_check");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(trailingPng)), "could_not_check");
const missingIhdr = new Uint8Array([137,80,78,71,13,10,26,10,...validChunk("IEND", new Uint8Array())]);
assert.equal(inspectImageLocationMetadata(missingIhdr), "could_not_check");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(missingIhdr)), "could_not_check");
const compressedZtxt = png(validChunk("zTXt", new TextEncoder().encode("XML:com.adobe.xmp\0\0compressed")), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(compressedZtxt), "could_not_check");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(compressedZtxt)), "could_not_check");
const unknownCritical = png(validChunk("ABCD", new Uint8Array()), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(unknownCritical), "could_not_check");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(unknownCritical)), "could_not_check");
const indexedWithoutPalette = png(validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
indexedWithoutPalette[25] = 3;
assert.equal(inspectImageLocationMetadata(indexedWithoutPalette), "could_not_check");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(indexedWithoutPalette)), "could_not_check");
const grayscaleSixteenBit = png(validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
grayscaleSixteenBit[24] = 16;
grayscaleSixteenBit[25] = 0;
assert.equal(inspectImageLocationMetadata(grayscaleSixteenBit), "no_gps_found");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(grayscaleSixteenBit)), "no_gps_found");
for (const malformedText of [
  png(validChunk("tEXt", new TextEncoder().encode("Comment without a separator")), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array())),
  png(validChunk("iTXt", new TextEncoder().encode("Comment\0")), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array())),
  png(validChunk("tEXt", new Uint8Array([...new TextEncoder().encode("Comment\0text"), 0, ...new TextEncoder().encode("more")])), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array())),
  png(validChunk("iTXt", new Uint8Array([...new TextEncoder().encode("Comment\0\0\0\0\0"), 0xff])), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array())),
]) {
  assert.equal(inspectImageLocationMetadata(malformedText), "could_not_check");
  assert.equal(await selectedImageLocationMetadata(asSelectedFile(malformedText)), "could_not_check");
}
const textGps = png(validChunk("tEXt", new TextEncoder().encode("XML:com.adobe.xmp\0exif:GPSLatitude")), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(textGps), "gps_found");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(textGps)), "gps_found");
const nonXmpItextGps = png(validChunk("iTXt", new TextEncoder().encode("Comment\0\0\0\0\0GPSLatitude")), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(nonXmpItextGps), "gps_found");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(nonXmpItextGps)), "gps_found");
const itxtWithLanguage = (language) => {
  const languageBytes = typeof language === "string" ? new TextEncoder().encode(language) : language;
  return png(validChunk("iTXt", new Uint8Array([...new TextEncoder().encode("Comment\0\0\0"), ...languageBytes, 0, 0, ...new TextEncoder().encode("text")])), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
};
for (const language of ["", "en", "es-419", "zh-Hans-CN", "ar-AE-u-nu-latn", "x-private", "i-klingon", "en-GB-oed", "de-CH-1901", "sl-rozaj-biske", "zh-cmn-Hans-CN", "en-a-foo-x-private"]) {
  const image = itxtWithLanguage(language);
  assert.equal(inspectImageLocationMetadata(image), "no_gps_found", `${language} should be valid`);
  assert.equal(await selectedImageLocationMetadata(asSelectedFile(image)), "no_gps_found", `${language} should be valid through File.slice()`);
}
for (const language of ["1", "en--US", "-en", "en-", "en-a", "en-x", "sl-rozaj-rozaj", "en-u-ca-gregory-u-nu-latn", "en-abcdefghi", new Uint8Array([101,110,45,255]), "de-419-Hans"]) {
  const image = itxtWithLanguage(language);
  assert.equal(inspectImageLocationMetadata(image), "could_not_check", `${language} should be invalid`);
  assert.equal(await selectedImageLocationMetadata(asSelectedFile(image)), "could_not_check", `${language} should be invalid through File.slice()`);
}
const repeatedExif = png(validChunk("eXIf", exif(false)), validChunk("eXIf", exif(false)), validChunk("IDAT", new Uint8Array()), validChunk("IEND", new Uint8Array()));
assert.equal(inspectImageLocationMetadata(repeatedExif), "could_not_check");
assert.equal(await selectedImageLocationMetadata(asSelectedFile(repeatedExif)), "could_not_check");

// Keep the client catalog fail-closed: a new message must have both supported
// languages and expose the same interpolation contract in each one.
assert.deepEqual(SUPPORTED_LOCALES, ["ja", "en"]);
const messageKeys = Object.keys(LOCAL_MESSAGES.ja).sort();
assert.equal(messageKeys.length, LOCAL_MESSAGE_ENTRY_COUNT);
assert.deepEqual(Object.keys(LOCAL_MESSAGES.en).sort(), messageKeys);
const placeholders = (message) => [...message.matchAll(/\{([^{}]+)\}/gu)].map((match) => match[1]).sort();
for (const key of messageKeys) {
  assert.equal(typeof LOCAL_MESSAGES.ja[key], "string", `ja.${key} must be text`);
  assert.equal(typeof LOCAL_MESSAGES.en[key], "string", `en.${key} must be text`);
  assert.notEqual(LOCAL_MESSAGES.ja[key], "", `ja.${key} must not be empty`);
  assert.notEqual(LOCAL_MESSAGES.en[key], "", `en.${key} must not be empty`);
  assert.deepEqual(placeholders(LOCAL_MESSAGES.ja[key]), placeholders(LOCAL_MESSAGES.en[key]), key);
}
const appSource = await readFile(new URL("../crates/synapse-local-http/assets/app.js", import.meta.url), "utf8");
for (const [, key] of appSource.matchAll(/\bt\("([a-z]+\.[A-Za-z0-9]+)"/gu)) {
  assert.ok(key in LOCAL_MESSAGES.ja, `missing client message: ${key}`);
}

const fields = [
  ["archive_name", "nightly-2026-08-27"],
  ["confirm_project_key", "demo"],
];
const form = new FakeForm({
  action: `${ORIGIN}/api/v1/projects/demo/archive-exports`,
  fields,
  dataset: { synapseApiForm: "json", confirmMaintenance: "archive-export" },
});

const ordinaryButton = new FakeButton(form);
const ordinaryRequest = formRequest(form, ordinaryButton);
assert.equal(ordinaryRequest.url.href, `${ORIGIN}/api/v1/projects/demo/archive-exports`);
assert.deepEqual(JSON.parse(ordinaryRequest.init.body), {
  archive_name: "nightly-2026-08-27",
  confirm_project_key: "demo",
});

const overrideButton = new FakeButton(form, {
  action: `${ORIGIN}/api/v1/projects/demo/operations/fsck`,
  explicitAction: true,
});
const overrideRequest = formRequest(form, overrideButton);
assert.equal(overrideRequest.url.href, `${ORIGIN}/api/v1/projects/demo/operations/fsck`);

let prevented = false;
await submitEnhancedForm({
  currentTarget: form,
  submitter: ordinaryButton,
  preventDefault() {
    prevented = true;
  },
});
assert.equal(prevented, true);
assert.equal(fetchCalled, false);
assert.match(confirmPrompt, /nightly-2026-08-27/u);
assert.equal(form.status.textContent, "The archive export was not started.");

const enhancedForm = new FakeForm({
  action: `${ORIGIN}/api/v1/projects/demo/archive-exports`,
  fields,
  dataset: { synapseApiForm: "json" },
});
enhanceApiForms({ querySelectorAll: () => [enhancedForm] });
assert.equal(enhancedForm.hidden, false);
assert.equal(enhancedForm.status.getAttribute("role"), "status");
assert.equal(enhancedForm.status.getAttribute("aria-live"), "polite");
assert.equal(enhancedForm.listeners.get("submit"), submitEnhancedForm);

assert.equal(
  operationSuccessMessage({
    state: "succeeded",
    kind: "archive_export",
    result: {
      archive_name: "nightly-2026-08-27",
      result_kind: "exported",
      report_equivalence_required: false,
    },
  }),
  "Archive “nightly-2026-08-27” was exported.",
);
assert.throws(
  () =>
    operationSuccessMessage({
      state: "succeeded",
      kind: "archive_export",
      result: {
        archive_name: "nightly-2026-08-27",
        result_kind: "unexpected",
        report_equivalence_required: false,
      },
    }),
  /archive-export result is invalid/u,
);

const restoreFields = [
  ["archive_name", "aaa-valid"],
  ["confirm_target_project_key", "demo"],
  ["confirm_empty_target", "true"],
];
function makeRestoreForm() {
  const restoreForm = new FakeForm({
    action: `${ORIGIN}/api/v1/projects/demo/archive-restores`,
    fields: restoreFields,
    dataset: {
      synapseApiForm: "json",
      archiveRestore: "true",
      restoreProjectKey: "demo",
    },
  });
  restoreForm.restoreLink = new FakeAnchor();
  const originalQuerySelector = restoreForm.querySelector.bind(restoreForm);
  restoreForm.querySelector = (selector) =>
    selector === "[data-synapse-restore-success-link]" ? restoreForm.restoreLink : originalQuerySelector(selector);
  return restoreForm;
}

const restoreForm = makeRestoreForm();

const restoreRequest = formRequest(restoreForm, new FakeButton(restoreForm));
assert.deepEqual(JSON.parse(restoreRequest.init.body), {
  archive_name: "aaa-valid",
  confirm_target_project_key: "demo",
  confirm_empty_target: true,
});

for (const invalidFields of [
  restoreFields.filter(([name]) => name !== "confirm_empty_target"),
  [
    ["archive_name", "aaa-valid"],
    ["confirm_target_project_key", "other"],
    ["confirm_empty_target", "true"],
  ],
  [
    ...restoreFields,
    ["confirm_empty_target", "true"],
  ],
  [...restoreFields, ["unknown", "value"]],
]) {
  const invalid = new FakeForm({
    action: `${ORIGIN}/api/v1/projects/demo/archive-restores`,
    fields: invalidFields,
    dataset: { synapseApiForm: "json", archiveRestore: "true", restoreProjectKey: "demo" },
  });
  assert.throws(() => formRequest(invalid, new FakeButton(invalid)), /archive restore confirmation/u);
}

confirmResult = false;
fetchCalled = false;
const cancelledRestoreForm = makeRestoreForm();
await submitEnhancedForm({
  currentTarget: cancelledRestoreForm,
  submitter: new FakeButton(cancelledRestoreForm),
  preventDefault() {},
});
assert.equal(fetchCalled, false);
assert.match(confirmPrompt, /aaa-valid/u);
assert.match(confirmPrompt, /demo/u);
assert.equal(cancelledRestoreForm.status.textContent, "The archive restore was not started.");
assert.equal(locationAssigns, 0);
assert.equal(locationReloads, 0);

const operationId = "a".repeat(22);
const capturedRequests = [];
const jsonResponse = (body) =>
  new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });
const successfulResponses = [
  jsonResponse({ state: "queued", operation_id: operationId, poll_path: `/api/v1/operations/${operationId}` }),
  jsonResponse({ operation_id: operationId, state: "queued" }),
  jsonResponse({ operation_id: operationId, state: "running" }),
  jsonResponse({
    operation_id: operationId,
    state: "succeeded",
    kind: "archive_restore",
    project_key: "demo",
    result: {
      archive_name: "aaa-valid",
      result_kind: "restored",
      report_equivalence_required: true,
    },
  }),
];
window.fetch = async (request) => {
  capturedRequests.push({ url: request.url, method: request.method, headers: request.headers, body: await request.text() });
  return successfulResponses.shift();
};
confirmResult = true;
const successfulRestoreForm = makeRestoreForm();
const successfulButton = new FakeButton(successfulRestoreForm);
successfulButton.setAttribute("data-synapse-submit", "");
const successfulInput = new HTMLInputElement();
successfulInput.disabled = false;
successfulRestoreForm.controls.push(successfulInput);
await submitEnhancedForm({
  currentTarget: successfulRestoreForm,
  submitter: successfulButton,
  preventDefault() {},
});
assert.deepEqual(JSON.parse(capturedRequests[0].body), {
  archive_name: "aaa-valid",
  confirm_target_project_key: "demo",
  confirm_empty_target: true,
});
assert.equal(capturedRequests[0].url, `${ORIGIN}/api/v1/projects/demo/archive-restores`);
assert.equal(capturedRequests[0].method, "POST");
assert.equal(capturedRequests[0].headers.get("X-Synapse-Local-Token"), "a".repeat(64));
assert.deepEqual(
  capturedRequests.slice(1).map(({ url, method }) => [url, method]),
  [
    [`${ORIGIN}/api/v1/operations/${operationId}`, "GET"],
    [`${ORIGIN}/api/v1/operations/${operationId}`, "GET"],
    [`${ORIGIN}/api/v1/operations/${operationId}`, "GET"],
  ],
);
assert.equal(successfulResponses.length, 0);
assert.equal(successfulRestoreForm.restoreLink.hidden, false);
assert.match(successfulRestoreForm.status.textContent, /creator-report/u);
assert.equal(successfulRestoreForm.getAttribute("aria-busy"), "false");
assert.equal(successfulButton.disabled, true);
assert.equal(successfulInput.disabled, true);
assert.equal(locationAssigns, 0);
assert.equal(locationReloads, 0);

const successfulStatus = successfulRestoreForm.status.textContent;
const successfulLink = successfulRestoreForm.restoreLink.hidden;
const requestCountAfterSuccess = capturedRequests.length;
const confirmationsAfterSuccess = confirmationCount;
await submitEnhancedForm({
  currentTarget: successfulRestoreForm,
  submitter: successfulButton,
  preventDefault() {},
});
assert.equal(capturedRequests.length, requestCountAfterSuccess);
assert.equal(confirmationCount, confirmationsAfterSuccess);
assert.equal(successfulRestoreForm.status.textContent, successfulStatus);
assert.equal(successfulRestoreForm.restoreLink.hidden, successfulLink);
assert.equal(successfulButton.disabled, true);
assert.equal(locationAssigns, 0);
assert.equal(locationReloads, 0);

for (const [terminal, expectedStatus] of [
  [{
    operation_id: operationId,
    state: "succeeded",
    kind: "archive_restore",
    project_key: "demo",
    result: { archive_name: "wrong", result_kind: "restored", report_equivalence_required: true },
  }, /archive-restore result is invalid/u],
  [{
    operation_id: operationId,
    state: "succeeded",
    kind: "archive_restore",
    project_key: "demo",
    result: { archive_name: "aaa-valid", result_kind: "restored", report_equivalence_required: false },
  }, /archive-restore result is invalid/u],
  [{
    operation_id: operationId,
    state: "succeeded",
    kind: "fsck",
    project_key: "demo",
    result: { clean: true, objects_verified: 0, issue_count: 0 },
  }, /maintenance operation status is invalid/u],
  [{
    operation_id: operationId,
    state: "succeeded",
    kind: "archive_restore",
    project_key: "other",
    result: { archive_name: "aaa-valid", result_kind: "restored", report_equivalence_required: true },
  }, /maintenance operation status is invalid/u],
  [{ operation_id: operationId, state: "failed", error: { detail: "restore failed" } }, /restore failed.*may already have been copied/u],
  [{ operation_id: operationId, state: "outcome_unknown", error: { detail: "restore unknown" } }, /restore unknown.*may already have been copied/u],
  [{
    operation_id: "b".repeat(22),
    state: "succeeded",
    kind: "archive_restore",
    project_key: "demo",
    result: { archive_name: "aaa-valid", result_kind: "restored", report_equivalence_required: true },
  }, /maintenance operation status is invalid/u],
]) {
  const failingForm = makeRestoreForm();
  failingForm.restoreLink.hidden = false;
  const sequence = [
    jsonResponse({ state: "queued", operation_id: operationId, poll_path: `/api/v1/operations/${operationId}` }),
    jsonResponse(terminal),
  ];
  window.fetch = async () => sequence.shift();
  await submitEnhancedForm({
    currentTarget: failingForm,
    submitter: new FakeButton(failingForm),
    preventDefault() {},
  });
  assert.equal(failingForm.restoreLink.hidden, true);
  assert.equal(failingForm.status.dataset.tone, "error");
  assert.match(failingForm.status.textContent, expectedStatus);
  assert.equal(failingForm.getAttribute("aria-busy"), "false");
  assert.equal(locationAssigns, 0);
  assert.equal(locationReloads, 0);
}

for (const initial of [
  {},
  {
    state: "succeeded",
    kind: "archive_restore",
    project_key: "demo",
    result: { archive_name: "aaa-valid", result_kind: "restored", report_equivalence_required: true },
  },
  { state: "succeeded", kind: "fsck", project_key: "demo", result: {} },
]) {
  const invalidReceiptForm = makeRestoreForm();
  invalidReceiptForm.restoreLink.hidden = false;
  window.fetch = async () => jsonResponse(initial);
  await submitEnhancedForm({
    currentTarget: invalidReceiptForm,
    submitter: new FakeButton(invalidReceiptForm),
    preventDefault() {},
  });
  assert.equal(invalidReceiptForm.restoreLink.hidden, true);
  assert.match(invalidReceiptForm.status.textContent, /archive restore receipt is invalid/u);
  assert.equal(invalidReceiptForm.status.dataset.tone, "error");
  assert.equal(locationAssigns, 0);
  assert.equal(locationReloads, 0);
}

// Only a pre-queue 409 archive_invalid problem means the name is taken.
// Other pre-queue refusals, and the same code from a queued job, keep their
// own messages.
const problemResponse = (status, code, detail) =>
  new Response(JSON.stringify({
    type: `urn:synapsegit:error:${code}`,
    title: "Problem",
    status,
    code,
    detail,
    request_id: "request",
    retryable: false,
  }), { status, headers: { "Content-Type": "application/problem+json" } });
confirmResult = true;
for (const [responses, expectedStatus] of [
  [
    [problemResponse(409, "archive_invalid", "The requested archive name already exists.")],
    /^An archive with this name already exists\. Use a new name\.$/u,
  ],
  [
    [problemResponse(400, "local_request_denied", "The project confirmation did not exactly match the requested project.")],
    /^The local safety checks rejected the request\./u,
  ],
  [
    [problemResponse(500, "archive_invalid", "Unexpected archive state.")],
    /^The archive could not be verified\./u,
  ],
  [
    [
      jsonResponse({ state: "queued", operation_id: operationId, poll_path: `/api/v1/operations/${operationId}` }),
      jsonResponse({ operation_id: operationId, state: "failed", error: { code: "archive_invalid", detail: "closure invalid" } }),
    ],
    /^The archive could not be verified\./u,
  ],
]) {
  const exportForm = new FakeForm({
    action: `${ORIGIN}/api/v1/projects/demo/archive-exports`,
    fields,
    dataset: { synapseApiForm: "json", confirmMaintenance: "archive-export" },
  });
  window.fetch = async () => responses.shift();
  await submitEnhancedForm({ currentTarget: exportForm, submitter: new FakeButton(exportForm), preventDefault() {} });
  assert.match(exportForm.status.textContent, expectedStatus);
  assert.equal(exportForm.status.dataset.tone, "error");
}

// The device's date picks among the server's dated suggestions, clears the
// field for a date whose names are all taken, and never replaces a value that
// differs from the server-rendered one.
const suggestedByDate = {
  "2026-12-11": "session-2026-12-11-1",
  "2026-12-12": "session-2026-12-12-2",
  "2026-12-13": null,
};
const datedField = (value = suggestedByDate["2026-12-12"]) => {
  const input = new HTMLInputElement();
  const hint = new HTMLElement();
  input.value = value;
  input.defaultValue = suggestedByDate["2026-12-12"];
  input.dataset.defaultsByDate = JSON.stringify(suggestedByDate);
  input.dataset.defaultHint = "default-hint";
  input.setAttribute("aria-describedby", "field-hint default-hint exists-notice");
  const root = { querySelectorAll: () => [input], getElementById: (id) => (id === "default-hint" ? hint : null) };
  return { input, hint, root };
};
const behind = datedField();
applyDeviceDateDefaults(behind.root, "2026-12-11");
assert.equal(behind.input.value, "session-2026-12-11-1");
assert.equal(behind.input.defaultValue, "session-2026-12-11-1");
assert.equal(behind.hint.hidden, false);
assert.equal(behind.input.getAttribute("aria-describedby"), "field-hint default-hint exists-notice");
const exhausted = datedField();
applyDeviceDateDefaults(exhausted.root, "2026-12-13");
assert.equal(exhausted.input.value, "");
assert.equal(exhausted.input.defaultValue, "");
assert.equal(exhausted.hint.hidden, true);
assert.equal(exhausted.input.getAttribute("aria-describedby"), "field-hint exists-notice");
const typed = datedField("my-own-name");
applyDeviceDateDefaults(typed.root, "2026-12-13");
assert.equal(typed.input.value, "my-own-name");
assert.equal(typed.hint.hidden, false);
const outside = datedField();
applyDeviceDateDefaults(outside.root, "2026-12-20");
assert.equal(outside.input.value, "session-2026-12-12-2");
assert.equal(outside.hint.hidden, false);
// Today's UTC date was exhausted, so the server rendered no value and a
// hidden hint; the device's date still has a suggestion.
const revealed = datedField("");
revealed.input.defaultValue = "";
revealed.hint.hidden = true;
revealed.input.setAttribute("aria-describedby", "field-hint exists-notice");
applyDeviceDateDefaults(revealed.root, "2026-12-11");
assert.equal(revealed.input.value, "session-2026-12-11-1");
assert.equal(revealed.hint.hidden, false);
assert.equal(revealed.input.getAttribute("aria-describedby"), "field-hint default-hint exists-notice");

// A rejected fetch means no HTTP response arrived (for example, the server
// stopped). It gets an actionable localized message instead of browser
// wording: a read says to reload, and a change, whose input the page still
// holds, says to check whether it took effect before retrying. Invalid
// requests, cancellation, and HTTP problems keep their own errors.
const networkFailure = async () => { throw new TypeError("Failed to fetch"); };
const readMessage = {
  en: "Cannot reach SynapseGit Local. Check that the server is running, then reload the page.",
  ja: "SynapseGit Localに接続できません。サーバーが動いているか確認し、ページを再読み込みしてください。",
};
const writeMessage = {
  en: "Cannot reach SynapseGit Local. Check that the server is running and whether the action took effect before trying again. Your input is still on this page.",
  ja: "SynapseGit Localに接続できません。サーバーが動いているか確認し、操作が反映されたかどうかを確かめてから、もう一度実行してください。入力した内容はこの画面に残っています。",
};
const fetchBeforeNetworkTests = window.fetch;
try {
  for (const [lang, fetchImpl, expected] of [
    ["en", networkFailure, writeMessage.en],
    ["ja", networkFailure, writeMessage.ja],
    ["en", async () => { throw new DOMException("The operation was aborted.", "AbortError"); }, "Request cancelled."],
    ["en", async () => new Response(JSON.stringify({ code: "storage_error", detail: "disk unavailable" }), {
      status: 503,
      headers: { "Content-Type": "application/problem+json" },
    }), "The local storage could not be accessed. Try again later. (Details: disk unavailable)"],
  ]) {
    document.documentElement.lang = lang;
    window.fetch = fetchImpl;
    const networkForm = new FakeForm({
      action: `${ORIGIN}/api/v1/projects/demo/operations/fsck`,
      fields: [["confirm_project_key", "demo"]],
      dataset: { synapseApiForm: "json" },
    });
    await submitEnhancedForm({ currentTarget: networkForm, submitter: new FakeButton(networkForm), preventDefault() {} });
    assert.equal(networkForm.status.textContent, expected);
    assert.equal(networkForm.status.dataset.tone, "error");
    assert.equal(networkForm.getAttribute("aria-busy"), "false");
  }

  for (const lang of ["en", "ja"]) {
    document.documentElement.lang = lang;
    window.fetch = networkFailure;
    for (const [init, expected] of [
      [{}, readMessage[lang]],
      [{ method: "HEAD" }, readMessage[lang]],
      [{ method: "POST", body: "{}" }, writeMessage[lang]],
      [{ method: "DELETE" }, writeMessage[lang]],
    ]) {
      await assert.rejects(apiFetch("/api/v1/projects", init), (error) =>
        error instanceof SynapseNetworkError && error instanceof TypeError &&
        error.message === expected && error.cause instanceof TypeError);
    }
  }
  document.documentElement.lang = "en";

  let sent = false;
  window.fetch = async () => { sent = true; return jsonResponse({}); };
  await assert.rejects(async () => apiFetch("/api/v1/projects", { method: "GET", body: "{}" }), (error) =>
    error instanceof TypeError && !(error instanceof SynapseNetworkError));
  assert.equal(sent, false, "an invalid request is never sent");

  // fetch rejects with the signal's reason; a TypeError reason stays itself.
  window.fetch = (request) => new Promise((_, reject) => {
    request.signal.addEventListener("abort", () => reject(request.signal.reason), { once: true });
  });
  for (const reason of [new TypeError("cancelled by the page"), new DOMException("Aborted", "AbortError")]) {
    const controller = new AbortController();
    const pending = apiFetch("/api/v1/projects", { method: "POST", body: "{}", signal: controller.signal });
    controller.abort(reason);
    await assert.rejects(pending, (error) => error === reason);
  }
} finally {
  window.fetch = fetchBeforeNetworkTests;
  document.documentElement.lang = "en";
}

console.log("local_app_ok: form_action json cancel live_region archive_result archive_restore default_names network_error");
