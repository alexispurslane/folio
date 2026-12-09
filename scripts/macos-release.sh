#!/usr/bin/env bash
# Local macOS verification and release automation backed by Nix distributed
# building (aarch64-darwin automatically dispatches to Alexiss-Mac-Studio).
#
# Subcommands:
#   check-macos [ref]    Build packages.aarch64-darwin.release (running cargo test
#                        in checkPhase, bundling Folio.app, verifying otool/signing/CLI)
#                        and post a GitHub commit status for pushed commits.
#   release-macos <tag>  Build packages.aarch64-darwin.release for <tag>, upload
#                        Folio-<tag>-aarch64-apple-darwin.app.zip to the GitHub Release,
#                        merge SHA256SUMS.txt, and post the macOS commit status.
#   release <tag>        Tag HEAD with <tag>, push main + <tag> to trigger Linux
#                        AppImage CI, build macOS in parallel, wait for the Linux
#                        release, then upload the macOS bundle and update SHA256SUMS.txt.
set -euo pipefail

STATUS_CONTEXT="macos / aarch64-darwin"

say() { printf '\n==> %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

require_repo_root() {
  git rev-parse --show-toplevel >/dev/null 2>&1 || die "run inside the folio git repository"
  cd "$(git rev-parse --show-toplevel)"
  [ -f flake.nix ] || die "flake.nix not found at repository root"
}

repo_slug() {
  gh repo view --json nameWithOwner --jq .nameWithOwner
}

commit_is_pushed() {
  local sha="$1"
  [ -n "$(git branch -r --contains "$sha" 2>/dev/null || true)" ]
}

post_commit_status() {
  local sha="$1"
  local state="$2"
  local description="$3"

  if [ "${FOLIO_SKIP_GH_STATUS:-0}" = "1" ]; then
    return 0
  fi
  if ! commit_is_pushed "$sha"; then
    say "skipping GitHub commit status for unpushed commit ${sha:0:7}"
    return 0
  fi

  local repo
  repo="$(repo_slug)"
  gh api "repos/${repo}/statuses/${sha}" \
    -f state="$state" \
    -f context="$STATUS_CONTEXT" \
    -f description="$description" >/dev/null
  say "posted GitHub status (${STATUS_CONTEXT}): ${state} on ${sha:0:7}"
}

build_darwin_release() {
  local flake_ref="$1"
  say "building ${flake_ref}#packages.aarch64-darwin.release via Nix (remote aarch64-darwin builder)"
  nix build --no-link --print-out-paths "${flake_ref}#packages.aarch64-darwin.release"
}

cmd_check_macos() {
  require_repo_root
  local ref="${1:-}"
  local sha flake_ref post_status=1

  if [ -z "$ref" ] && [ -n "$(git status --porcelain)" ]; then
    say "working tree has uncommitted changes; building current tree without posting GitHub status"
    flake_ref="."
    sha=""
    post_status=0
  else
    ref="${ref:-HEAD}"
    sha="$(git rev-parse --verify "${ref}^{commit}")"
    flake_ref="git+file://${PWD}?rev=${sha}"
  fi

  if [ "$post_status" -eq 1 ]; then
    post_commit_status "$sha" "pending" "Building and testing aarch64-darwin Folio.app via Nix"
  fi

  local out
  if out="$(build_darwin_release "$flake_ref")"; then
    ls -lh "$out"
    if [ "$post_status" -eq 1 ]; then
      post_commit_status "$sha" "success" "Nix checkPhase tests and Folio.app bundle passed on aarch64-darwin"
    fi
    say "macOS check passed: ${out}"
  else
    if [ "$post_status" -eq 1 ]; then
      post_commit_status "$sha" "failure" "Nix aarch64-darwin build or checkPhase tests failed"
    fi
    exit 1
  fi
}

wait_for_release() {
  local tag="$1"
  local attempts=120
  local i
  for ((i = 1; i <= attempts; i++)); do
    if gh release view "$tag" >/dev/null 2>&1; then
      return 0
    fi
    if [ "$i" -eq 1 ]; then
      say "waiting for GitHub Release ${tag} from Linux release workflow..."
    fi
    sleep 15
  done
  die "timed out waiting for GitHub Release ${tag} to appear"
}

upload_macos_to_release() {
  local tag="$1"
  local sha="$2"
  local zip_store_path="$3"

  local artifact="Folio-${tag}-aarch64-apple-darwin.app.zip"
  local workdir
  workdir="$(mktemp -d)"
  # shellcheck disable=SC2064
  trap "rm -rf -- '${workdir}'" RETURN

  cp -L "$zip_store_path" "${workdir}/${artifact}"
  chmod 0644 "${workdir}/${artifact}"
  (cd "$workdir" && sha256sum "$artifact" > "${artifact}.sha256")
  cat "${workdir}/${artifact}.sha256"

  wait_for_release "$tag"

  say "uploading ${artifact} to GitHub Release ${tag}"
  gh release upload "$tag" "${workdir}/${artifact}" --clobber

  say "merging ${artifact} checksum into SHA256SUMS.txt"
  local merged="${workdir}/SHA256SUMS.txt"
  if gh release download "$tag" --pattern "SHA256SUMS.txt" --dir "$workdir" --clobber >/dev/null 2>&1; then
    grep -v "  ${artifact}\$" "$merged" > "${merged}.filtered" || true
    mv "${merged}.filtered" "$merged"
  else
    : > "$merged"
  fi
  cat "${workdir}/${artifact}.sha256" >> "$merged"
  sort -k2 "$merged" -o "$merged"
  cat "$merged"

  gh release upload "$tag" "$merged" --clobber
  post_commit_status "$sha" "success" "Nix checkPhase tests and Folio.app bundle uploaded for ${tag}"

  local url
  url="$(gh release view "$tag" --json url --jq .url)"
  say "macOS artifact attached to ${url}"
}

cmd_release_macos() {
  require_repo_root
  local tag="${1:-}"
  [[ "$tag" == v* ]] || die "usage: release-macos <vX.Y.Z>"

  local sha
  sha="$(git rev-parse --verify "${tag}^{commit}")"
  local out
  out="$(build_darwin_release "git+file://${PWD}?rev=${sha}")"
  upload_macos_to_release "$tag" "$sha" "$out"
}

cmd_release() {
  require_repo_root
  local tag="${1:-}"
  [[ "$tag" == v* ]] || die "usage: release <vX.Y.Z>"
  [ -z "$(git status --porcelain)" ] || die "working tree must be clean before tagging ${tag}"

  local cargo_ver
  cargo_ver="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
  if [ "$cargo_ver" != "${tag#v}" ]; then
    die "Cargo.toml workspace version (${cargo_ver}) does not match tag ${tag}; bump Cargo.toml first"
  fi

  local head_sha
  head_sha="$(git rev-parse HEAD)"

  if git rev-parse --verify "refs/tags/${tag}" >/dev/null 2>&1; then
    local tag_sha
    tag_sha="$(git rev-parse "${tag}^{commit}")"
    [ "$tag_sha" = "$head_sha" ] || die "tag ${tag} already exists on ${tag_sha:0:7}, not HEAD (${head_sha:0:7})"
    say "reusing existing tag ${tag} on ${head_sha:0:7}"
  else
    say "creating annotated tag ${tag} on ${head_sha:0:7}"
    git tag -a "$tag" -m "Release ${tag}"
  fi

  say "pushing main and ${tag} to trigger Linux AppImage release workflow"
  git push origin HEAD
  git push origin "$tag"

  # Build macOS immediately in parallel while GitHub Actions builds Linux AppImages.
  local out
  out="$(build_darwin_release "git+file://${PWD}?rev=${head_sha}")"
  upload_macos_to_release "$tag" "$head_sha" "$out"
}

subcmd="${1:-}"
shift || true
case "$subcmd" in
  check-macos)   cmd_check_macos "$@" ;;
  release-macos) cmd_release_macos "$@" ;;
  release)       cmd_release "$@" ;;
  *)             die "usage: macos-release.sh <check-macos|release-macos|release> [args...]" ;;
esac
