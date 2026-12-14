import test from "node:test";
import assert from "node:assert/strict";
import core from "./bridge_core.js";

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
    { name: "Custom Blog", url: "https://blog.example.org" },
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
  assert.throws(() => core.normalizeCustomDomainPattern("http://insecure.example.org"));
  assert.throws(() => core.normalizeCustomDomainPattern("javascript:alert(1)"));
});
