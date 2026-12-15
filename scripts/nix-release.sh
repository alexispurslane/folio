#!/usr/bin/env bash
# Local/distributed Nix verification and release automation across all Folio targets:
#   - x86_64-linux   (local host on aleph)
#   - aarch64-linux  (remote Nix builder, e.g. nix-rosetta)
#   - aarch64-darwin (remote Nix builder, e.g. Alexiss-Mac-Studio)
#
# Subcommands:
#   check [ref]                         Build packages.<sys>.release for all 3 targets in parallel
#                                       and post per-target GitHub commit statuses (nix / <sys>).
#   check-linux [ref]                   Same as check for x86_64-linux and aarch64-linux only.
#   check-macos [ref]                   Same as check for aarch64-darwin only.
#   release <vX.Y.Z> [--notes-file F]   Build and test all 3 targets in parallel via Nix first;
#                                       only after all targets pass, tag HEAD with <tag>, push
#                                       main + <tag>, create/update the GitHub Release with all
#                                       3 artifacts + SHA256SUMS.txt, and post commit statuses.
#   release-tag <vX.Y.Z> [--notes-file F]
#                                       Build all 3 targets for an already-existing git tag <tag>,
#                                       post commit statuses, and create/update the GitHub Release.
#   release-macos <vX.Y.Z>              Build and attach only the aarch64-darwin bundle for <tag>.
#
# Override target systems at any time via FOLIO_SYSTEMS="x86_64-linux aarch64-linux".
set -euo pipefail

ALL_SYSTEMS=(x86_64-linux aarch64-linux aarch64-darwin)
LINUX_SYSTEMS=(x86_64-linux aarch64-linux)
MACOS_SYSTEMS=(aarch64-darwin)

say() { printf '\n==> %s\n' "$*" >&2; }
info() { printf '    %s\n' "$*" >&2; }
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
  [ -n "$(git branch -r --contains "$sha" 2>/dev/null || true)" ] \
    || [ -n "$(git tag --points-at "$sha" 2>/dev/null | head -n 1)" ]
}

status_context_for() {
  printf 'nix / %s' "$1"
}

artifact_name_for() {
  local sys="$1"
  local tag="$2"
  case "$sys" in
    x86_64-linux)   printf 'Folio-%s-x86_64.AppImage' "$tag" ;;
    aarch64-linux)  printf 'Folio-%s-aarch64.AppImage' "$tag" ;;
    aarch64-darwin) printf 'Folio-%s-aarch64-apple-darwin.app.zip' "$tag" ;;
    *)              die "unsupported system: ${sys}" ;;
  esac
}

host_linux_system() {
  if [ "$(uname -s)" != "Linux" ]; then
    return 0
  fi
  case "$(uname -m)" in
    x86_64)        printf 'x86_64-linux' ;;
    aarch64|arm64) printf 'aarch64-linux' ;;
  esac
}

post_commit_status() {
  local sha="$1"
  local sys="$2"
  local state="$3"
  local description="$4"
  local target_url="${5:-}"

  if [ "${FOLIO_SKIP_GH_STATUS:-0}" = "1" ] || [ -z "$sha" ]; then
    return 0
  fi
  if ! commit_is_pushed "$sha"; then
    return 0
  fi

  local repo context
  repo="$(repo_slug)"
  context="$(status_context_for "$sys")"

  local args=(-f "state=${state}" -f "context=${context}" -f "description=${description}")
  if [ -n "$target_url" ]; then
    args+=(-f "target_url=${target_url}")
  fi

  gh api "repos/${repo}/statuses/${sha}" "${args[@]}" >/dev/null
  info "status (${context}): ${state} on ${sha:0:7}"
}

build_one_system() {
  local sys="$1"
  local flake_ref="$2"
  local sha="$3"
  local post_status="$4"
  local workdir="$5"

  local log_file="${workdir}/${sys}.log"
  local out_file="${workdir}/${sys}.out"
  local host_sys
  host_sys="$(host_linux_system)"

  if [ "$post_status" -eq 1 ]; then
    post_commit_status "$sha" "$sys" "pending" "Building and testing ${sys} release artifact via Nix"
  fi

  info "[${sys}] building ${flake_ref}#packages.${sys}.release..."
  local start_ts end_ts elapsed out
  start_ts="$(date +%s)"

  if out="$(nix build --no-link --print-out-paths "${flake_ref}#packages.${sys}.release" 2>"$log_file")"; then
    if [ -n "$host_sys" ] && [ "$sys" = "$host_sys" ]; then
      if ! "$out" --appimage-extract-and-run --version >>"$log_file" 2>&1; then
        if [ "$post_status" -eq 1 ]; then
          post_commit_status "$sha" "$sys" "failure" "AppImage --version smoke test failed on ${sys}"
        fi
        info "[${sys}] FAILED AppImage smoke test"
        return 1
      fi
    fi

    end_ts="$(date +%s)"
    elapsed=$((end_ts - start_ts))
    printf '%s\n' "$out" > "$out_file"
    if [ "$post_status" -eq 1 ]; then
      post_commit_status "$sha" "$sys" "success" "Nix tests and release bundle passed on ${sys} (${elapsed}s)"
    fi
    info "[${sys}] PASSED in ${elapsed}s -> ${out}"
    return 0
  else
    end_ts="$(date +%s)"
    elapsed=$((end_ts - start_ts))
    if [ "$post_status" -eq 1 ]; then
      post_commit_status "$sha" "$sys" "failure" "Nix build or checkPhase tests failed on ${sys} (${elapsed}s)"
    fi
    info "[${sys}] FAILED in ${elapsed}s"
    return 1
  fi
}

build_systems_parallel() {
  local flake_ref="$1"
  local sha="$2"
  local post_status="$3"
  local workdir="$4"
  shift 4
  local systems=("$@")

  local has_aarch64_linux=0
  local has_aarch64_darwin=0
  local sys
  for sys in "${systems[@]}"; do
    [ "$sys" = "aarch64-linux" ] && has_aarch64_linux=1
    [ "$sys" = "aarch64-darwin" ] && has_aarch64_darwin=1
  done

  if [ "${FOLIO_PARALLEL_MAC_BUILDERS:-0}" != "1" ] \
    && [ "$has_aarch64_linux" -eq 1 ] \
    && [ "$has_aarch64_darwin" -eq 1 ]; then
    say "building ${#systems[@]} target(s) via Nix (serializing aarch64-linux and aarch64-darwin on shared Mac Studio host): ${systems[*]}"
    local -A pids=()
    local other_systems=()
    for sys in "${systems[@]}"; do
      if [ "$sys" != "aarch64-linux" ] && [ "$sys" != "aarch64-darwin" ]; then
        other_systems+=("$sys")
        build_one_system "$sys" "$flake_ref" "$sha" "$post_status" "$workdir" &
        pids["$sys"]=$!
      fi
    done

    local aarch64_failed_file="${workdir}/aarch64.failed"
    (
      local f=()
      if ! build_one_system "aarch64-linux" "$flake_ref" "$sha" "$post_status" "$workdir"; then
        f+=("aarch64-linux")
      fi
      if [ "${#f[@]}" -eq 0 ] || [ "$post_status" -eq 1 ]; then
        if ! build_one_system "aarch64-darwin" "$flake_ref" "$sha" "$post_status" "$workdir"; then
          f+=("aarch64-darwin")
        fi
      fi
      if [ "${#f[@]}" -gt 0 ]; then
        printf '%s\n' "${f[@]}" > "$aarch64_failed_file"
        exit 1
      fi
    ) &
    local aarch64_pid=$!

    local failed=()
    for sys in "${other_systems[@]}"; do
      if ! wait "${pids[$sys]}"; then
        failed+=("$sys")
      fi
    done
    if ! wait "$aarch64_pid"; then
      if [ -f "$aarch64_failed_file" ]; then
        while IFS= read -r sys; do
          [ -n "$sys" ] && failed+=("$sys")
        done < "$aarch64_failed_file"
      else
        failed+=("aarch64-linux" "aarch64-darwin")
      fi
    fi

    if [ "${#failed[@]}" -gt 0 ]; then
      say "build failed for: ${failed[*]}"
      for sys in "${failed[@]}"; do
        printf '\n--- tail of %s build log ---\n' "$sys" >&2
        tail -n 60 "${workdir}/${sys}.log" >&2 || true
      done
      return 1
    fi
    return 0
  fi

  say "building ${#systems[@]} target(s) in parallel via Nix: ${systems[*]}"

  local -A pids=()
  for sys in "${systems[@]}"; do
    build_one_system "$sys" "$flake_ref" "$sha" "$post_status" "$workdir" &
    pids["$sys"]=$!
  done

  local failed=()
  for sys in "${systems[@]}"; do
    if ! wait "${pids[$sys]}"; then
      failed+=("$sys")
    fi
  done

  if [ "${#failed[@]}" -gt 0 ]; then
    say "build failed for: ${failed[*]}"
    for sys in "${failed[@]}"; do
      printf '\n--- tail of %s build log ---\n' "$sys" >&2
      tail -n 60 "${workdir}/${sys}.log" >&2 || true
    done
    return 1
  fi
}

resolve_systems() {
  local default_group="$1"
  if [ -n "${FOLIO_SYSTEMS:-}" ]; then
    # shellcheck disable=SC2206
    TARGET_SYSTEMS=(${FOLIO_SYSTEMS})
    return 0
  fi
  case "$default_group" in
    all)   TARGET_SYSTEMS=("${ALL_SYSTEMS[@]}") ;;
    linux) TARGET_SYSTEMS=("${LINUX_SYSTEMS[@]}") ;;
    macos) TARGET_SYSTEMS=("${MACOS_SYSTEMS[@]}") ;;
    *)     die "unknown target group: ${default_group}" ;;
  esac
}

cmd_check() {
  require_repo_root
  local group="$1"
  local ref="${2:-}"
  resolve_systems "$group"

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
    if ! commit_is_pushed "$sha"; then
      say "commit ${sha:0:7} is not pushed yet; skipping GitHub commit statuses"
      post_status=0
    fi
  fi

  local workdir
  workdir="$(mktemp -d)"
  # shellcheck disable=SC2064
  trap "rm -rf -- '${workdir}'" EXIT

  build_systems_parallel "$flake_ref" "$sha" "$post_status" "$workdir" "${TARGET_SYSTEMS[@]}"

  say "all checks passed:"
  local sys out size
  for sys in "${TARGET_SYSTEMS[@]}"; do
    out="$(cat "${workdir}/${sys}.out")"
    size="$(du -hL "$out" | cut -f1)"
    printf '  %-16s %s  %s\n' "$sys" "$size" "$out" >&2
  done
}

publish_artifacts_to_release() {
  local tag="$1"
  local sha="$2"
  local flake_ref="$3"
  local notes_file="$4"
  local workdir="$5"
  shift 5
  local systems=("$@")

  local dist="${workdir}/dist"
  mkdir -p "$dist"

  local signing_key="${FOLIO_RELEASE_SIGNING_KEY:-$HOME/.config/folio/release-signing.key}"
  local pubkey_file="crates/folio-integrations/release-signing.pub"
  local folio_sign_bin=""
  if [ "${FOLIO_ALLOW_UNSIGNED_RELEASE:-0}" != "1" ]; then
    [ -f "$signing_key" ] || die "hybrid PQ release signing key not found: ${signing_key} (set FOLIO_RELEASE_SIGNING_KEY or generate via folio-sign keygen)"
    [ -f "$pubkey_file" ] || die "pinned hybrid PQ public key not found: ${pubkey_file}"
    local host_sys folio_pkg_out
    host_sys="$(host_linux_system)"
    [ -n "$host_sys" ] || host_sys="$(nix eval --impure --raw --expr 'builtins.currentSystem')"
    folio_pkg_out="$(nix build --no-link --print-out-paths "${flake_ref}#packages.${host_sys}.folio")"
    folio_sign_bin="${folio_pkg_out}/bin/folio-sign"
    [ -x "$folio_sign_bin" ] || die "folio-sign binary not found at ${folio_sign_bin}"
  fi

  local staged_files=()
  local sig_files=()
  local sys out artifact
  for sys in "${systems[@]}"; do
    out="$(cat "${workdir}/${sys}.out")"
    artifact="$(artifact_name_for "$sys" "$tag")"
    cp -L "$out" "${dist}/${artifact}"
    case "$artifact" in
      *.AppImage) chmod 0755 "${dist}/${artifact}" ;;
      *)          chmod 0644 "${dist}/${artifact}" ;;
    esac
    (cd "$dist" && sha256sum "$artifact" > "${artifact}.sha256")
    staged_files+=("${dist}/${artifact}")
    if [ -n "$folio_sign_bin" ]; then
      "$folio_sign_bin" sign "$signing_key" "${dist}/${artifact}" "${dist}/${artifact}.sig"
      "$folio_sign_bin" verify "$pubkey_file" "${dist}/${artifact}" "${dist}/${artifact}.sig"
      chmod 0644 "${dist}/${artifact}.sig"
      sig_files+=("${dist}/${artifact}.sig")
    fi
  done

  local merged="${dist}/SHA256SUMS.txt"
  local release_exists=0
  if gh release view "$tag" >/dev/null 2>&1; then
    release_exists=1
    if gh release download "$tag" --pattern "SHA256SUMS.txt" --dir "$dist" --clobber >/dev/null 2>&1; then
      for sys in "${systems[@]}"; do
        artifact="$(artifact_name_for "$sys" "$tag")"
        grep -v "  ${artifact}\$" "$merged" > "${merged}.filtered" || true
        mv "${merged}.filtered" "$merged"
      done
    else
      : > "$merged"
    fi
  else
    : > "$merged"
  fi

  for sys in "${systems[@]}"; do
    artifact="$(artifact_name_for "$sys" "$tag")"
    cat "${dist}/${artifact}.sha256" >> "$merged"
  done
  sort -k2 "$merged" -o "$merged"

  local upload_files=("${staged_files[@]}" "${sig_files[@]}" "$merged")

  say "staged release artifacts, hybrid PQ signatures, and SHA256SUMS.txt:"
  ls -lh "${upload_files[@]}" >&2
  cat "$merged" >&2

  if [ "$release_exists" -eq 1 ]; then
    say "updating existing GitHub Release ${tag}"
    gh release upload "$tag" "${upload_files[@]}" --clobber
    if [ -n "$notes_file" ]; then
      gh release edit "$tag" --notes-file "$notes_file"
    fi
  else
    say "creating GitHub Release ${tag}"
    local create_args=("$tag" "${upload_files[@]}" --title "$tag")
    if [[ "$tag" == *-* ]]; then
      create_args+=(--prerelease)
    fi
    if [ -n "$notes_file" ]; then
      create_args+=(--notes-file "$notes_file")
    else
      create_args+=(--generate-notes)
    fi
    gh release create "${create_args[@]}"
  fi

  local url
  url="$(gh release view "$tag" --json url --jq .url)"
  for sys in "${systems[@]}"; do
    post_commit_status "$sha" "$sys" "success" "Nix tests passed and ${tag} release artifact uploaded (${sys})" "$url"
  done
  say "release ${tag} published at ${url}"
}

parse_release_args() {
  TAG=""
  NOTES_FILE=""
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --notes-file)
        [ "$#" -ge 2 ] || die "--notes-file requires a path"
        NOTES_FILE="$2"
        [ -f "$NOTES_FILE" ] || die "notes file not found: ${NOTES_FILE}"
        shift 2
        ;;
      -*)
        die "unknown option: $1"
        ;;
      *)
        if [ -z "$TAG" ]; then
          TAG="$1"
        else
          die "unexpected argument: $1"
        fi
        shift
        ;;
    esac
  done
  [[ "$TAG" == v* ]] || die "release tag must start with 'v' (e.g. v0.2.0)"
}

cmd_release() {
  require_repo_root
  local group="$1"
  shift
  parse_release_args "$@"
  resolve_systems "$group"

  [ -z "$(git status --porcelain)" ] || die "working tree must be clean before tagging ${TAG}"

  local cargo_ver
  cargo_ver="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
  if [ "$cargo_ver" != "${TAG#v}" ]; then
    die "Cargo.toml workspace version (${cargo_ver}) does not match tag ${TAG}; bump Cargo.toml first"
  fi

  local head_sha tag_exists=0
  head_sha="$(git rev-parse HEAD)"

  if git rev-parse --verify "refs/tags/${TAG}" >/dev/null 2>&1; then
    local tag_sha
    tag_sha="$(git rev-parse "${TAG}^{commit}")"
    [ "$tag_sha" = "$head_sha" ] || die "tag ${TAG} already exists on ${tag_sha:0:7}, not HEAD (${head_sha:0:7})"
    tag_exists=1
  fi

  local signing_key="${FOLIO_RELEASE_SIGNING_KEY:-$HOME/.config/folio/release-signing.key}"
  if [ "${FOLIO_ALLOW_UNSIGNED_RELEASE:-0}" != "1" ]; then
    [ -f "$signing_key" ] || die "hybrid PQ release signing key not found: ${signing_key}"
    [ -f "crates/folio-integrations/release-signing.pub" ] || die "pinned hybrid PQ public key not found: crates/folio-integrations/release-signing.pub"
  fi

  local workdir
  workdir="$(mktemp -d)"
  # shellcheck disable=SC2064
  trap "rm -rf -- '${workdir}'" EXIT

  local flake_ref="git+file://${PWD}?rev=${head_sha}"
  build_systems_parallel "$flake_ref" "$head_sha" 0 "$workdir" "${TARGET_SYSTEMS[@]}"

  if [ "$tag_exists" -eq 1 ]; then
    say "reusing existing tag ${TAG} on ${head_sha:0:7}"
  else
    say "creating annotated tag ${TAG} on ${head_sha:0:7}"
    git tag -a "$TAG" -m "Release ${TAG}"
  fi

  say "pushing main and ${TAG} to origin"
  git push origin HEAD
  git push origin "$TAG"

  publish_artifacts_to_release "$TAG" "$head_sha" "$flake_ref" "$NOTES_FILE" "$workdir" "${TARGET_SYSTEMS[@]}"
}

cmd_release_tag() {
  require_repo_root
  local group="$1"
  shift
  parse_release_args "$@"
  resolve_systems "$group"

  local signing_key="${FOLIO_RELEASE_SIGNING_KEY:-$HOME/.config/folio/release-signing.key}"
  if [ "${FOLIO_ALLOW_UNSIGNED_RELEASE:-0}" != "1" ]; then
    [ -f "$signing_key" ] || die "hybrid PQ release signing key not found: ${signing_key}"
    [ -f "crates/folio-integrations/release-signing.pub" ] || die "pinned hybrid PQ public key not found: crates/folio-integrations/release-signing.pub"
  fi

  local sha
  sha="$(git rev-parse --verify "${TAG}^{commit}")"
  say "building and publishing ${TAG} (${sha:0:7}) for: ${TARGET_SYSTEMS[*]}"

  local workdir
  workdir="$(mktemp -d)"
  # shellcheck disable=SC2064
  trap "rm -rf -- '${workdir}'" EXIT

  local flake_ref="git+file://${PWD}?rev=${sha}"
  build_systems_parallel "$flake_ref" "$sha" 1 "$workdir" "${TARGET_SYSTEMS[@]}"
  publish_artifacts_to_release "$TAG" "$sha" "$flake_ref" "$NOTES_FILE" "$workdir" "${TARGET_SYSTEMS[@]}"
}

subcmd="${1:-}"
shift || true
case "$subcmd" in
  check)         cmd_check all "$@" ;;
  check-linux)   cmd_check linux "$@" ;;
  check-macos)   cmd_check macos "$@" ;;
  release)       cmd_release all "$@" ;;
  release-tag)   cmd_release_tag all "$@" ;;
  release-macos) cmd_release_tag macos "$@" ;;
  *)             die "usage: nix-release.sh <check|check-linux|check-macos|release|release-tag|release-macos> [args...]" ;;
esac
