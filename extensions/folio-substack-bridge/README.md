# Folio Substack Bridge

Manifest V3 browser companion extension for Zen Browser, Firefox, and Chrome/Chromium.

## How it works

1. When you publish to a Substack publication in Folio, Folio starts a one-shot HTTP server on `127.0.0.1` with a random single-use token and opens `https://<your-pub>.substack.com/publish/posts#folio_job=<port>:<token>`.
2. Because URL `#fragments` stay local to the browser, Substack servers never receive the port or token.
3. The content script removes the `#fragment` from the address bar immediately, fetches the ProseMirror draft and PNG images from `127.0.0.1` through the extension background script, uploads images to `/api/v1/image`, saves or updates the draft via `/api/v1/drafts`, sends the `draft_id` back to Folio, and opens the draft review page so you can click Substack's Publish button.

## Package the extension

Run from the repository root:

```bash
cargo xtask build-extension
```

This creates:

- `target/extensions/folio-substack-bridge.xpi` (Zen Browser and Firefox; copies `signed/folio-substack-bridge.xpi` automatically when present)
- `target/extensions/chrome/` (unpacked Chrome, Chromium, Brave, Arc directory)
- `target/extensions/folio-substack-bridge-chrome.zip` (zipped Chrome package)

## Install in Zen Browser or Firefox

Folio bundles the extension inside the Nix package, Linux AppImage, and macOS `.app` bundle and syncs it into your local data directory when you open **Settings > Integrations > Connect Substack**.

For permanent installation on standard Release builds of Firefox and Zen, sign the `.xpi` once per extension release via Mozilla Add-ons (AMO) unlisted signing:

```bash
AMO_JWT_ISSUER=... AMO_JWT_SECRET=... cargo xtask build-extension --sign
```

That stores the signed archive at `extensions/folio-substack-bridge/signed/folio-substack-bridge.xpi`, which Nix and `xtask` bundle automatically. Once signed by Mozilla, an unlisted `.xpi` stays installed permanently with no expiration.

For local testing without signing:

1. Open `about:debugging#/runtime/this-firefox`.
2. Click **Load Temporary Add-on** and select `folio-substack-bridge.xpi` (active until browser restart).

## Install in Chrome, Chromium, or Brave

1. Open `chrome://extensions`.
2. Enable **Developer mode**.
3. Click **Load unpacked** and select `extensions/folio-substack-bridge/`.

## Custom Substack domains

If your Substack uses a custom domain (such as `blog.example.org`), click the Folio Substack Bridge toolbar icon, enter your domain, and click **Enable** so the browser grants host permission for `https://<domain>/publish/*`.

## Run protocol tests

```bash
node --test extensions/folio-substack-bridge/bridge_core.test.mjs
```
