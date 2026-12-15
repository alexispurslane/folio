// Pure protocol helpers shared by background.js, content.js, popup.js, and Node tests.

(function (root) {
  "use strict";

  const HASH_RE = /^#folio_(job|connect)=([0-9]{1,5}):([A-Za-z0-9_-]{16,128})$/;
  const TOKEN_RE = /^[A-Za-z0-9_-]{16,128}$/;
  const DNS_LABEL_RE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
  const IPV4_RE = /^(?:\d{1,3}\.){3}\d{1,3}$/;
  const PLACEHOLDER_PREFIX = "folio-upload://";

  function isValidBridgePort(port) {
    return Number.isInteger(port) && port >= 1 && port <= 65535;
  }

  function isValidBridgeToken(token) {
    return typeof token === "string" && TOKEN_RE.test(token);
  }

  function assertValidBridgeAuth(port, token) {
    if (!isValidBridgePort(port)) {
      throw new Error("Invalid Folio bridge port.");
    }
    if (!isValidBridgeToken(token)) {
      throw new Error("Invalid Folio bridge token.");
    }
  }

  function isValidPublicDomain(host) {
    if (
      typeof host !== "string" ||
      !host ||
      host.length > 253 ||
      !host.includes(".") ||
      host.includes(":") ||
      host.startsWith("[") ||
      IPV4_RE.test(host) ||
      host === "localhost" ||
      host.endsWith(".localhost")
    ) {
      return false;
    }
    return host.split(".").every((label) => DNS_LABEL_RE.test(label));
  }

  function isSubstackSubdomainHost(host) {
    const lower = String(host || "").toLowerCase();
    if (!lower.endsWith(".substack.com")) {
      return false;
    }
    const slug = lower.slice(0, -".substack.com".length);
    return slug !== "www" && !slug.includes(".") && DNS_LABEL_RE.test(slug);
  }

  function parseFolioHash(hash) {
    if (typeof hash !== "string") {
      return null;
    }
    const m = HASH_RE.exec(hash.trim());
    if (!m) {
      return null;
    }
    const port = Number.parseInt(m[2], 10);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      return null;
    }
    return {
      kind: m[1],
      port,
      token: m[3],
    };
  }

  function cloneAndReplaceNode(node, uploadedByPlaceholder) {
    if (!node || typeof node !== "object") {
      return node;
    }
    const copy = Array.isArray(node) ? node.map((item) => cloneAndReplaceNode(item, uploadedByPlaceholder)) : { ...node };
    if (Array.isArray(copy)) {
      return copy;
    }
    if (copy.type === "image2" && copy.attrs && typeof copy.attrs.src === "string") {
      const rawSrc = copy.attrs.src;
      if (rawSrc.startsWith(PLACEHOLDER_PREFIX)) {
        const id = rawSrc.slice(PLACEHOLDER_PREFIX.length);
        const uploaded =
          uploadedByPlaceholder && Object.hasOwn(uploadedByPlaceholder, id)
            ? uploadedByPlaceholder[id]
            : null;
        if (!uploaded || typeof uploaded.url !== "string" || !uploaded.url) {
          throw new Error(`Missing uploaded Substack image for placeholder "${id}"`);
        }
        const attrs = { ...copy.attrs };
        attrs.src = uploaded.url;
        attrs.internalRedirect = uploaded.url;
        if (Number.isFinite(uploaded.imageWidth) && uploaded.imageWidth > 0) {
          attrs.width = uploaded.imageWidth;
        }
        if (Number.isFinite(uploaded.imageHeight) && uploaded.imageHeight > 0) {
          attrs.height = uploaded.imageHeight;
        }
        if (Number.isFinite(uploaded.bytes) && uploaded.bytes > 0) {
          attrs.bytes = uploaded.bytes;
        }
        if (typeof uploaded.contentType === "string" && uploaded.contentType) {
          attrs.type = uploaded.contentType;
        }
        attrs.isProcessing = false;
        copy.attrs = attrs;
      }
    }
    if (Array.isArray(copy.content)) {
      copy.content = copy.content.map((child) => cloneAndReplaceNode(child, uploadedByPlaceholder));
    }
    return copy;
  }

  function replaceImagePlaceholders(doc, uploadedByPlaceholder) {
    if (!doc || typeof doc !== "object") {
      throw new Error("ProseMirror document must be an object");
    }
    return cloneAndReplaceNode(doc, uploadedByPlaceholder || {});
  }

  function buildSubstackDraftRequestBody(job, resolvedDocJson, userId) {
    const body = {
      draft_title: typeof job.title === "string" ? job.title : "",
      draft_subtitle: typeof job.subtitle === "string" ? job.subtitle : "",
      draft_body: typeof resolvedDocJson === "string" ? resolvedDocJson : JSON.stringify(resolvedDocJson),
      type: "newsletter",
      audience: "everyone",
    };
    if (Number.isInteger(userId) && userId > 0) {
      body.draft_bylines = [{ id: userId, is_guest: false }];
    }
    return body;
  }

  function normalizePublicationFromRecord(pub) {
    if (!pub || typeof pub !== "object") {
      return null;
    }
    let substackOrigin = null;
    if (typeof pub.subdomain === "string" && pub.subdomain.trim()) {
      const slug = pub.subdomain.trim().toLowerCase();
      if (slug !== "www" && DNS_LABEL_RE.test(slug)) {
        substackOrigin = `https://${slug}.substack.com`;
      }
    }
    let origin = null;
    if (typeof pub.custom_domain === "string" && pub.custom_domain.trim()) {
      const raw = pub.custom_domain.trim();
      const candidate = raw.includes("://") ? raw : `https://${raw}`;
      try {
        const parsed = new URL(candidate);
        const host = parsed.hostname.replace(/\.+$/, "").toLowerCase();
        if (parsed.protocol === "https:" && !parsed.port && isValidPublicDomain(host)) {
          origin = `https://${host}`;
        }
      } catch {
        origin = null;
      }
    }
    if (!origin) {
      origin = substackOrigin;
    }
    if (!origin) {
      return null;
    }
    const name = typeof pub.name === "string" && pub.name.trim() ? pub.name.trim() : origin;
    if (substackOrigin && substackOrigin !== origin) {
      return { name, url: origin, substack_url: substackOrigin };
    }
    return { name, url: origin };
  }

  function extractPublicationsFromSelfProfile(profile) {
    if (!profile || typeof profile !== "object") {
      return [];
    }
    const rawList = [];
    if (Array.isArray(profile.publicationUsers)) {
      for (const entry of profile.publicationUsers) {
        if (entry && entry.publication) {
          rawList.push(entry.publication);
        }
      }
    }
    if (Array.isArray(profile.publications)) {
      for (const pub of profile.publications) {
        rawList.push(pub);
      }
    }
    const seen = new Set();
    const out = [];
    for (const raw of rawList) {
      const normalized = normalizePublicationFromRecord(raw);
      if (!normalized || seen.has(normalized.url)) {
        continue;
      }
      seen.add(normalized.url);
      out.push(normalized);
    }
    return out;
  }

  function normalizeCustomDomainPattern(rawOrigin) {
    if (typeof rawOrigin !== "string" || !rawOrigin.trim()) {
      throw new Error("Enter a custom Substack domain (for example blog.example.org).");
    }
    const trimmed = rawOrigin.trim();
    const candidate = trimmed.includes("://") ? trimmed : `https://${trimmed}`;
    const parsed = new URL(candidate);
    if (parsed.protocol !== "https:") {
      throw new Error("Custom Substack domain must use https://.");
    }
    if (parsed.username || parsed.password) {
      throw new Error("Custom Substack domain must not contain credentials.");
    }
    if (parsed.port) {
      throw new Error("Custom Substack domain must not specify a non-default port.");
    }
    const host = parsed.hostname.replace(/\.+$/, "").toLowerCase();
    if (!isValidPublicDomain(host)) {
      throw new Error("Enter a valid public domain name.");
    }
    return `https://${host}/publish/*`;
  }

  function customDomainScriptId(rawPattern) {
    const normalized = normalizeCustomDomainPattern(rawPattern);
    const parsed = new URL(normalized.replace(/\/\*$/, "/"));
    return `folio-custom-${parsed.hostname.toLowerCase()}`;
  }

  function isAllowedPublishSenderUrl(rawUrl) {
    if (typeof rawUrl !== "string" || !rawUrl) {
      return false;
    }
    try {
      const parsed = new URL(rawUrl);
      if (parsed.protocol !== "https:") {
        return false;
      }
      return parsed.pathname === "/publish" || parsed.pathname.startsWith("/publish/");
    } catch {
      return false;
    }
  }

  function isOriginAllowedForPublication(currentOrigin, publicationUrl, pairedSubstackUrl = null) {
    try {
      const cur = new URL(currentOrigin);
      const pub = new URL(publicationUrl);
      if (cur.protocol !== "https:" || pub.protocol !== "https:") {
        return false;
      }
      if (cur.port || pub.port) {
        return false;
      }
      const curHost = cur.hostname.replace(/\.+$/, "").toLowerCase();
      const pubHost = pub.hostname.replace(/\.+$/, "").toLowerCase();
      if (curHost === pubHost) {
        return true;
      }
      if (typeof pairedSubstackUrl === "string" && pairedSubstackUrl.trim()) {
        const paired = new URL(pairedSubstackUrl.trim());
        if (paired.protocol !== "https:" || paired.port) {
          return false;
        }
        const pairedHost = paired.hostname.replace(/\.+$/, "").toLowerCase();
        return isSubstackSubdomainHost(pairedHost) && curHost === pairedHost;
      }
      return false;
    } catch {
      return false;
    }
  }

  const api = {
    parseFolioHash,
    replaceImagePlaceholders,
    buildSubstackDraftRequestBody,
    extractPublicationsFromSelfProfile,
    normalizeCustomDomainPattern,
    customDomainScriptId,
    isValidBridgePort,
    isValidBridgeToken,
    assertValidBridgeAuth,
    isAllowedPublishSenderUrl,
    isOriginAllowedForPublication,
  };

  if (typeof module !== "undefined" && module.exports) {
    module.exports = api;
  } else {
    root.FolioBridgeCore = api;
  }
})(typeof globalThis !== "undefined" ? globalThis : this);
