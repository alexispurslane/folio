import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";
import core from "./bridge_core.js";

const EXT_DIR = path.dirname(fileURLToPath(import.meta.url));

test("parseFolioHash accepts valid #folio_job and #folio_connect fragments and rejects malformed ones", () => {
  const validToken = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-";
  assert.deepEqual(core.parseFolioHash(`#folio_job=45123:${validToken}`), {
    kind: "job",
    port: 45123,
    token: validToken,
  });
  assert.deepEqual(core.parseFolioHash(`#folio_connect=8080:${validToken}`), {
    kind: "connect",
    port: 8080,
    token: validToken,
  });

  for (const bad of [
    "",
    "#other=123:abcd",
    "#folio_job=0:AbCdEfGhIjKlMnOpQrStUvWx",
    "#folio_job=70000:AbCdEfGhIjKlMnOpQrStUvWx",
    "#folio_job=45123:short",
    "#folio_job=45123:bad token with spaces!!",
  ]) {
    assert.equal(core.parseFolioHash(bad), null, `expected null for ${bad}`);
  }
});

test("replaceImagePlaceholders substitutes all folio-upload:// image2 nodes immutably and rejects missing uploads", () => {
  const doc = {
    type: "doc",
    attrs: { schemaVersion: "v1" },
    content: [
      { type: "paragraph", content: [{ type: "text", text: "Hello" }] },
      {
        type: "captionedImage",
        content: [
          {
            type: "image2",
            attrs: { src: "folio-upload://table-1", width: 640, height: 200, alt: "Bench" },
          },
          { type: "caption", content: [{ type: "text", text: "Bench" }] },
        ],
      },
      {
        type: "captionedImage",
        content: [
          { type: "image2", attrs: { src: "https://remote.example/img.png", alt: "Remote" } },
        ],
      },
    ],
  };

  const resolved = core.replaceImagePlaceholders(doc, {
    "table-1": {
      url: "https://substack-post-media.s3.amazonaws.com/public/images/abc.png",
      imageWidth: 640,
      imageHeight: 200,
      bytes: 12345,
      contentType: "image/png",
    },
  });

  // Original input object is not mutated
  assert.equal(doc.content[1].content[0].attrs.src, "folio-upload://table-1");
  // Placeholder replaced with full Substack CDN attrs
  const imgAttrs = resolved.content[1].content[0].attrs;
  assert.equal(imgAttrs.src, "https://substack-post-media.s3.amazonaws.com/public/images/abc.png");
  assert.equal(imgAttrs.internalRedirect, imgAttrs.src);
  assert.equal(imgAttrs.width, 640);
  assert.equal(imgAttrs.height, 200);
  assert.equal(imgAttrs.bytes, 12345);
  assert.equal(imgAttrs.type, "image/png");
  assert.equal(imgAttrs.isProcessing, false);
  // Remote image stays untouched
  assert.equal(resolved.content[2].content[0].attrs.src, "https://remote.example/img.png");

  assert.throws(() => core.replaceImagePlaceholders(doc, {}), /table-1/);
});

test("buildSubstackDraftRequestBody formats Substack newsletter payload cleanly", () => {
  const body = core.buildSubstackDraftRequestBody(
    {
      title: "My Essay",
      subtitle: "A short deck",
    },
    '{"type":"doc","content":[]}',
    98765
  );
  assert.equal(body.draft_title, "My Essay");
  assert.equal(body.draft_subtitle, "A short deck");
  assert.equal(body.draft_body, '{"type":"doc","content":[]}');
  assert.equal(body.type, "newsletter");
  assert.equal(body.audience, "everyone");
  assert.deepEqual(body.draft_bylines, [{ id: 98765, is_guest: false }]);
});

test("extractPublicationsFromSelfProfile normalizes subdomains and custom domains without duplicates", () => {
  const profile = {
    id: 42,
    publicationUsers: [
      {
        publication: {
          name: "Alexis Notes",
          subdomain: "alexis",
          custom_domain: null,
        },
      },
      {
        publication: {
          name: "Custom Blog",
          subdomain: "customblog",
          custom_domain: "blog.example.org",
        },
      },
      {
        publication: {
          name: "Duplicate",
          subdomain: "alexis",
        },
      },
    ],
  };

  assert.deepEqual(core.extractPublicationsFromSelfProfile(profile), [
    { name: "Alexis Notes", url: "https://alexis.substack.com" },
    {
      name: "Custom Blog",
      url: "https://blog.example.org",
      substack_url: "https://customblog.substack.com",
    },
  ]);
});

test("normalizeCustomDomainPattern converts https origins to publish match pattern and rejects unsafe inputs", () => {
  assert.equal(
    core.normalizeCustomDomainPattern("https://Blog.Example.ORG/p/123"),
    "https://blog.example.org/publish/*"
  );
  assert.equal(
    core.normalizeCustomDomainPattern("essays.example.org"),
    "https://essays.example.org/publish/*"
  );
  for (const bad of [
    "http://insecure.example.org",
    "javascript:alert(1)",
    "https://127.0.0.1",
    "https://192.168.1.10",
    "https://[::1]",
    "https://localhost",
    "https://foo.localhost",
    "https://blog.example.org:8443",
    "https://user:pass@blog.example.org",
    "https://a..b.example.org",
  ]) {
    assert.throws(() => core.normalizeCustomDomainPattern(bad), `expected reject for ${bad}`);
  }
});

test("customDomainScriptId avoids collisions on shared prefixes and bridge auth + origin guards enforce boundaries", () => {
  const idA = core.customDomainScriptId("https://newsletter-alpha-one.example.org/publish/*");
  const idB = core.customDomainScriptId("https://newsletter-alpha-two.example.org/publish/*");
  assert.notEqual(idA, idB);
  assert.equal(idA, "folio-custom-newsletter-alpha-one.example.org");

  const validToken = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-";
  assert.doesNotThrow(() => core.assertValidBridgeAuth(45123, validToken));
  for (const [port, token] of [
    ["3000/admin#", validToken],
    [0, validToken],
    [70000, validToken],
    [45123.5, validToken],
    [45123, "short"],
    [45123, "bad token with spaces!"],
  ]) {
    assert.throws(() => core.assertValidBridgeAuth(port, token));
  }

  assert.equal(core.isAllowedPublishSenderUrl("https://alexis.substack.com/publish/posts"), true);
  assert.equal(core.isAllowedPublishSenderUrl("https://blog.example.org/publish/home"), true);
  assert.equal(core.isAllowedPublishSenderUrl("http://alexis.substack.com/publish/posts"), false);
  assert.equal(core.isAllowedPublishSenderUrl("https://alexis.substack.com/p/some-post"), false);

  assert.equal(
    core.isOriginAllowedForPublication("https://alexis.substack.com", "https://alexis.substack.com"),
    true
  );
  assert.equal(
    core.isOriginAllowedForPublication("https://other.substack.com", "https://alexis.substack.com"),
    false
  );
  assert.equal(
    core.isOriginAllowedForPublication("https://www.substack.com", "https://blog.example.org"),
    false
  );
  // Custom domain without a paired Substack subdomain MUST reject arbitrary *.substack.com origins!
  assert.equal(
    core.isOriginAllowedForPublication("https://evil.substack.com", "https://blog.example.org"),
    false
  );
  // Custom domain WITH a paired Substack subdomain allows ONLY that paired subdomain and itself.
  assert.equal(
    core.isOriginAllowedForPublication(
      "https://alexis.substack.com",
      "https://blog.example.org",
      "https://alexis.substack.com"
    ),
    true
  );
  assert.equal(
    core.isOriginAllowedForPublication(
      "https://evil.substack.com",
      "https://blog.example.org",
      "https://alexis.substack.com"
    ),
    false
  );

  // Prototype keys must never satisfy placeholder lookups
  const protoDoc = {
    type: "doc",
    content: [{ type: "image2", attrs: { src: "folio-upload://toString" } }],
  };
  assert.throws(() => core.replaceImagePlaceholders(protoDoc, {}), /toString/);
});

test("content.js uses single-arg Promise browser.runtime.sendMessage on Firefox/Zen, strips hash synchronously, ignores hashchange, and checks ack.ok", async () => {
  const validToken = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-";
  const sentMessages = [];
  const replacedUrls = [];
  const addedListeners = [];
  const assignedUrls = [];

  const sendMessageCalls = [];
  const fakeBrowser = {
    runtime: {
      sendMessage(...args) {
        sendMessageCalls.push(args);
        if (args.length !== 1) {
          throw new TypeError("browser.runtime.sendMessage does not accept a callback argument");
        }
        const msg = args[0];
        sentMessages.push(msg);
        if (msg.type === "folio:fetch_job") {
          return Promise.resolve({
            ok: true,
            job: {
              publication_url: "https://alexis.substack.com",
              existing_draft_id: null,
              title: "Essay",
              subtitle: "",
              draft_body: JSON.stringify({
                type: "doc",
                content: [{ type: "image2", attrs: { src: "folio-upload://table-0" } }],
              }),
              images: [{ placeholder_id: "table-0", mime_type: "image/png" }],
            },
          });
        }
        if (msg.type === "folio:fetch_image") {
          return Promise.resolve({ ok: true, dataUri: "data:image/png;base64,AAAA" });
        }
        if (msg.type === "folio:post_result") {
          return Promise.resolve({ ok: false, error: "bridge rejected result" });
        }
        return Promise.resolve({ ok: true });
      },
    },
  };

  const fakeWindow = {
    location: {
      origin: "https://alexis.substack.com",
      pathname: "/publish/posts",
      search: "",
      hash: `#folio_job=45123:${validToken}`,
      assign(url) {
        assignedUrls.push(url);
      },
    },
    history: {
      replaceState(_s, _t, url) {
        replacedUrls.push(url);
        fakeWindow.location.hash = "";
      },
    },
    addEventListener(evt, fn) {
      addedListeners.push([evt, fn]);
    },
  };

  const fakeDoc = {
    body: null,
    getElementById: () => null,
    addEventListener: () => {},
  };

  const fetchCalls = [];
  const context = vm.createContext({
    browser: fakeBrowser,
    window: fakeWindow,
    document: fakeDoc,
    FolioBridgeCore: core,
    setTimeout,
    fetch: async (url) => {
      fetchCalls.push(url);
      if (url === "/api/v1/user/profile/self") {
        return { ok: true, status: 200, json: async () => ({ id: 7 }) };
      }
      if (url === "/api/v1/image") {
        return {
          ok: true,
          status: 200,
          json: async () => ({ url: "https://cdn.example/img.png", imageWidth: 10, imageHeight: 10 }),
        };
      }
      if (url === "/api/v1/drafts") {
        return { ok: true, status: 200, json: async () => ({ id: "999" }) };
      }
      throw new Error(`unexpected fetch ${url}`);
    },
  });
  context.globalThis = context;

  const contentSrc = fs.readFileSync(path.join(EXT_DIR, "content.js"), "utf8");
  vm.runInContext(contentSrc, context);
  // Hash must be stripped synchronously during initial document_start execution
  assert.deepEqual(replacedUrls, ["/publish/posts"]);
  assert.equal(
    addedListeners.some(([evt]) => evt === "hashchange"),
    false,
    "content.js must not listen to page-triggerable hashchange"
  );

  // Let async job complete
  await new Promise((r) => setTimeout(r, 40));

  assert.ok(sendMessageCalls.length >= 3, "expected fetch_job, fetch_image, and post_result calls");
  assert.ok(sentMessages.some((m) => m.type === "folio:fetch_image" && m.placeholderId === "table-0"));
  // Because post_result returned { ok: false }, content.js must NOT navigate away
  assert.deepEqual(assignedUrls, []);
});

test("background.js enforces sender identity, blocks content scripts from custom domain registration, and validates port/token", async () => {
  let listener = null;
  const fetchCalls = [];
  const registered = [];

  const fakeBrowser = {
    runtime: {
      id: "folio-ext-id",
      getURL: (p) => `moz-extension://folio-ext-id/${p}`,
      onMessage: {
        addListener(fn) {
          listener = fn;
        },
      },
    },
    scripting: {
      unregisterContentScripts: async () => {},
      registerContentScripts: async (specs) => {
        registered.push(...specs);
      },
    },
    storage: {
      local: {
        get: async () => ({ customDomains: [] }),
        set: async () => {},
      },
    },
  };

  const context = vm.createContext({
    browser: fakeBrowser,
    FolioBridgeCore: core,
    Uint8Array,
    btoa: (s) => Buffer.from(s, "binary").toString("base64"),
    fetch: async (url) => {
      fetchCalls.push(url);
      if (url.endsWith("/v1/job")) {
        return { ok: true, status: 200, json: async () => ({ title: "Hi", images: [{ placeholder_id: "p1" }] }) };
      }
      if (url.endsWith("/v1/image/p1")) {
        return { ok: true, status: 200, arrayBuffer: async () => new Uint8Array([1, 2, 3]).buffer };
      }
      return { ok: true, status: 200, json: async () => ({ received: true }) };
    },
  });
  context.globalThis = context;

  const bgSrc = fs.readFileSync(path.join(EXT_DIR, "background.js"), "utf8");
  vm.runInContext(bgSrc, context);
  assert.ok(listener, "background.js must register onMessage listener");

  const dispatch = (msg, sender) =>
    new Promise((resolve) => {
      const keepOpen = listener(msg, sender, resolve);
      if (!keepOpen) {
        resolve({ ok: false, error: "ignored" });
      }
    });

  const validToken = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-";
  const tabSender = {
    id: "folio-ext-id",
    tab: { id: 1, url: "https://alexis.substack.com/publish/posts" },
    url: "https://alexis.substack.com/publish/posts",
  };
  const popupSender = {
    id: "folio-ext-id",
    url: "moz-extension://folio-ext-id/popup.html",
  };

  // 1. Foreign extension ID rejected
  const foreignRes = await dispatch(
    { type: "folio:fetch_job", port: 45123, token: validToken },
    { id: "evil-ext", tab: { id: 1 }, url: "https://alexis.substack.com/publish/posts" }
  );
  assert.equal(foreignRes.ok, false);

  // 2. Content script cannot register custom domains
  const csRegRes = await dispatch(
    { type: "folio:register_custom_domain", pattern: "https://blog.example.org/publish/*" },
    tabSender
  );
  assert.equal(csRegRes.ok, false);

  // 3. String port injection is rejected before fetch
  const badPortRes = await dispatch(
    { type: "folio:fetch_job", port: "3000/admin#", token: validToken },
    tabSender
  );
  assert.equal(badPortRes.ok, false);
  assert.equal(fetchCalls.length, 0);

  // 4. Popup can register custom domain with document_start and collision-free ID
  const popRegRes = await dispatch(
    { type: "folio:register_custom_domain", pattern: "https://newsletter-alpha-one.example.org/publish/*" },
    popupSender
  );
  assert.equal(popRegRes.ok, true);
  assert.equal(registered[0].id, "folio-custom-newsletter-alpha-one.example.org");
  assert.equal(registered[0].runAt, "document_start");

  // 5. fetch_job does NOT eagerly download images; fetch_image downloads one image on demand
  const jobRes = await dispatch(
    { type: "folio:fetch_job", port: 45123, token: validToken },
    tabSender
  );
  assert.equal(jobRes.ok, true);
  assert.equal(jobRes.imageDataUris, undefined);
  assert.deepEqual(fetchCalls, ["http://127.0.0.1:45123/v1/job"]);

  const imgRes = await dispatch(
    { type: "folio:fetch_image", port: 45123, token: validToken, placeholderId: "p1", mimeType: "image/png" },
    tabSender
  );
  assert.equal(imgRes.ok, true);
  assert.equal(imgRes.dataUri, "data:image/png;base64,AQID");
});

test("content.js retries HTTP 429 image upload with Retry-After before succeeding", async () => {
  const validToken = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-";
  let imageAttempts = 0;
  const postedResults = [];
  const sleepDelays = [];

  const fakeBrowser = {
    runtime: {
      sendMessage(msg) {
        if (msg.type === "folio:fetch_job") {
          return Promise.resolve({
            ok: true,
            job: {
              publication_url: "https://alexis.substack.com",
              existing_draft_id: null,
              title: "Retry Test",
              subtitle: "",
              draft_body: JSON.stringify({
                type: "doc",
                content: [{ type: "image2", attrs: { src: "folio-upload://p0" } }],
              }),
              images: [{ placeholder_id: "p0", mime_type: "image/png" }],
            },
          });
        }
        if (msg.type === "folio:fetch_image") {
          return Promise.resolve({ ok: true, dataUri: "data:image/png;base64,AAAA" });
        }
        if (msg.type === "folio:post_result") {
          postedResults.push(msg.payload);
          return Promise.resolve({ ok: true });
        }
        return Promise.resolve({ ok: true });
      },
    },
  };

  const fakeWindow = {
    location: {
      origin: "https://alexis.substack.com",
      pathname: "/publish/posts",
      search: "",
      hash: `#folio_job=45123:${validToken}`,
      assign() {},
    },
    history: { replaceState() {} },
    addEventListener() {},
  };
  const fakeDoc = { readyState: "complete", body: null, addEventListener() {} };

  const context = vm.createContext({
    window: fakeWindow,
    document: fakeDoc,
    browser: fakeBrowser,
    FolioBridgeCore: core,
    setTimeout(fn, ms) {
      sleepDelays.push(ms);
      fn();
    },
    fetch: async (url) => {
      if (url === "/api/v1/user/profile/self") {
        return { ok: true, status: 200, json: async () => ({ id: 42 }) };
      }
      if (url === "/api/v1/image") {
        imageAttempts += 1;
        if (imageAttempts === 1) {
          return {
            ok: false,
            status: 429,
            headers: { get: (k) => (k.toLowerCase() === "retry-after" ? "0.05" : null) },
          };
        }
        return {
          ok: true,
          status: 200,
          json: async () => ({ url: "https://substackcdn.com/img.png", imageWidth: 10, imageHeight: 10 }),
        };
      }
      if (url === "/api/v1/drafts") {
        return { ok: true, status: 200, json: async () => ({ id: 99 }) };
      }
      throw new Error(`unexpected fetch ${url}`);
    },
  });
  context.globalThis = context;

  const contentSrc = fs.readFileSync(path.join(EXT_DIR, "content.js"), "utf8");
  vm.runInContext(contentSrc, context);
  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));

  assert.equal(imageAttempts, 2, "image upload must retry once after HTTP 429");
  assert.ok(sleepDelays.includes(50), `expected Retry-After delay 50ms, got ${JSON.stringify(sleepDelays)}`);
  assert.equal(postedResults.length, 1);
  assert.equal(postedResults[0].ok, true);
  assert.equal(postedResults[0].draft_id, "99");
});
