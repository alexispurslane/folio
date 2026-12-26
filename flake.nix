{
  description = "Folio: high-speed WYSIWYG Markdown focus writer with print typography and Firefox citation sync";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/c555305170f8bdcc9d420912c04cdf3d6d61d08c";
    nix-appimage = {
      url = "github:ralismark/nix-appimage/28b2101de3f7d0a30e3fff0ed4b6862adba42939";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      nix-appimage,
      rust-overlay,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      folioVersion = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;

      mkCommon =
        pkgs:
        let
          linuxRuntimeLibs = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
            pkgs.wayland
            pkgs.libxkbcommon
            pkgs.vulkan-loader
            pkgs.libglvnd
            pkgs.libx11
            pkgs.libxcursor
            pkgs.libxrandr
            pkgs.libxi
            pkgs.sqlite
            pkgs.dbus
          ];

          iosevkaEtoileProse =
            let
              src = pkgs.iosevka-bin.override { variant = "Etoile"; };
            in
            pkgs.runCommand "folio-iosevka-etoile-prose" { } ''
              mkdir -p "$out/share/fonts/truetype"
              ln -s "${src}/share/fonts/truetype/IosevkaEtoile-Regular.ttc" "$out/share/fonts/truetype/"
              ln -s "${src}/share/fonts/truetype/IosevkaEtoile-Bold.ttc" "$out/share/fonts/truetype/"
            '';

          iosevkaComfyDuoProse =
            let
              src = pkgs.iosevka-comfy.comfy-wide-motion-duo;
            in
            pkgs.runCommand "folio-iosevka-comfy-duo-prose" { } ''
              mkdir -p "$out/share/fonts/truetype"
              for style in normalregularupright normalregularitalic normalboldupright normalbolditalic; do
                ln -s "${src}/share/fonts/truetype/iosevka-comfy-wide-motion-duo-$style.ttf" "$out/share/fonts/truetype/"
              done
            '';

          bundledFonts = pkgs.symlinkJoin {
            name = "folio-bundled-fonts";
            paths = [
              pkgs.ia-writer-quattro
              pkgs.ia-writer-duospace
              pkgs.ia-writer-mono
              iosevkaEtoileProse
              iosevkaComfyDuoProse
              pkgs.courier-prime
              pkgs.inter
              pkgs.stix-two
            ];
          };
        in
        {
          inherit linuxRuntimeLibs bundledFonts;
        };
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          inherit (mkCommon pkgs) linuxRuntimeLibs bundledFonts;
          fs = pkgs.lib.fileset;
          folioFileset = fs.unions [
            ./Cargo.toml
            ./Cargo.lock
            ./clippy.toml
            ./crates
            ./docs/oauth-client-metadata.json
            ./extensions
            ./patches
            ./xtask
          ];
          folioSrc = fs.toSource {
            root = ./.;
            fileset = folioFileset;
          };
          webSrc = fs.toSource {
            root = ./.;
            fileset = fs.unions [
              folioFileset
              ./web
              ./assets
            ];
          };
          bundledFontconfig = pkgs.makeFontsConf { fontDirectories = [ bundledFonts ]; };

          # Single fixed-output vendor derivation (runs locally once instead of
          # dispatching 600+ per-crate unpack derivations over SSH to nix-rosetta).
          cargoHash = "sha256-VMp/DoOoJY+jHoy6+iQhmyojmyZK1WzqzlluuzW79wo=";
          folioCargoDeps = pkgs.rustPlatform.fetchCargoVendor {
            pname = "folio";
            version = folioVersion;
            src = folioSrc;
            hash = cargoHash;
          };

          folioDict = pkgs.stdenv.mkDerivation {
            pname = "folio-dict";
            version = folioVersion;
            src = folioSrc;
            cargoDeps = folioCargoDeps;

            nativeBuildInputs = [
              pkgs.rustPlatform.cargoSetupHook
              pkgs.rustc
              pkgs.cargo
            ];

            CARGO_INCREMENTAL = "0";

            buildPhase = ''
              runHook preBuild
              cargo build --offline --frozen --profile mutants -p folio-spell --bin folio-dict-build
              runHook postBuild
            '';

            installPhase = ''
              runHook preInstall
              mkdir -p "$out/share/folio"
              ./target/mutants/folio-dict-build \
                --scowl-dir "${pkgs.scowl}/share/dict" \
                --wiktionary-dz "${pkgs.dictdDBs.wiktionary}/share/dictd/wiktionary-en.dict.dz" \
                --output "$out/share/folio/en.fst"
              runHook postInstall
            '';

            meta = with pkgs.lib; {
              description = "Compiled SCOWL + Wiktionary FST spellcheck dictionary for Folio";
              license = licenses.bsd0;
              platforms = platforms.unix;
            };
          };

          folio = pkgs.rustPlatform.buildRustPackage {
            pname = "folio";
            version = folioVersion;
            src = folioSrc;
            cargoDeps = folioCargoDeps;

            # Heavy Rust workspace build: require big-parallel so low-power laptops
            # delegate compilation to remote builders instead of compiling locally.
            requiredSystemFeatures = [ "big-parallel" ];

            # Keep full ThinLTO + single-CGU release optimization for the shipped binary
            # in buildPhase, while running checkPhase tests under the non-LTO mutants profile.
            checkType = "mutants";

            nativeBuildInputs = [
              pkgs.pkg-config
              pkgs.makeWrapper
            ]
            ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
              pkgs.copyDesktopItems
            ];

            nativeCheckInputs = [
              pkgs.ffmpeg
            ];

            buildInputs = [
              pkgs.aws-lc
              pkgs.sqlite
            ]
            ++ linuxRuntimeLibs;

            FOLIO_FONT_DIR = "${bundledFonts}/share/fonts";
            FOLIO_DICT_DIR = "${folioDict}/share/folio";
            FONTCONFIG_FILE = bundledFontconfig;
            ICED_TEST_BACKEND = "tiny-skia";
            SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";

            desktopItems = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
              (pkgs.makeDesktopItem {
                name = "folio";
                desktopName = "Folio";
                genericName = "Markdown Focus Writer";
                comment = "High-speed WYSIWYG Markdown focus writer with print typography and citation sync";
                exec = "folio %F";
                icon = "folio";
                terminal = false;
                categories = [
                  "Office"
                  "WordProcessor"
                  "TextEditor"
                ];
                mimeTypes = [
                  "text/markdown"
                  "text/x-markdown"
                ];
              })
            ];

            postBuild = ''
              cargo build --offline --frozen -p xtask
              xtaskBin=$(find target -maxdepth 3 -path '*/debug/xtask' -type f | head -n 1)
              if [ -z "$xtaskBin" ]; then
                echo "xtask binary not found in target/" >&2
                exit 1
              fi
              "$xtaskBin" build-extension --out-dir "$TMPDIR/folio-extensions/folio-substack-bridge"
            '';

            postInstall = ''
              install -Dm644 "${folioDict}/share/folio/en.fst" "$out/share/folio/en.fst"
              install -Dm644 "${./assets/folio.svg}" "$out/share/icons/hicolor/scalable/apps/folio.svg"
              mkdir -p "$out/share/folio/extensions"
              cp -R "$TMPDIR/folio-extensions/folio-substack-bridge" "$out/share/folio/extensions/folio-substack-bridge"
              rm -f "$out/bin/folio-dict-build"
            '';

            postFixup = ''
              wrapArgs=(
                --prefix PATH : "${pkgs.lib.makeBinPath [ pkgs.ffmpeg ]}"
                --set-default FOLIO_FONT_DIR "${bundledFonts}/share/fonts"
                --set-default FOLIO_DICT_DIR "$out/share/folio"
                --set-default FOLIO_EXTENSIONS_DIR "$out/share/folio/extensions"
                --set-default SSL_CERT_FILE "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
              )
              ${pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
                wrapArgs+=(
                  --run 'if [ -z "''${FONTCONFIG_FILE:-}" ] && [ ! -e /etc/fonts/fonts.conf ]; then export FONTCONFIG_FILE="${bundledFontconfig}"; fi'
                  --prefix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath linuxRuntimeLibs}"
                )
              ''}
              wrapProgram "$out/bin/folio" "''${wrapArgs[@]}"
            '';

            meta = with pkgs.lib; {
              description = "High-speed native WYSIWYG Markdown focus writer with print typography and Firefox/Zen citation sync";
              license = licenses.bsd0;
              platforms = platforms.unix;
              mainProgram = "folio";
            };
          };

          web = pkgs.stdenv.mkDerivation {
            pname = "folio-web";
            version = folioVersion;
            src = webSrc;
            cargoDeps = folioCargoDeps;

            requiredSystemFeatures = [ "big-parallel" ];

            nativeBuildInputs = [
              pkgs.rustPlatform.cargoSetupHook
              pkgs.rustc
              pkgs.cargo
              pkgs.lld
              pkgs.wasm-bindgen-cli
              pkgs.binaryen
              pkgs.imagemagick
            ];

            CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_LINKER = "${pkgs.lld}/bin/wasm-ld";
            CARGO_INCREMENTAL = "0";
            FOLIO_FONT_DIR = "${bundledFonts}/share/fonts";
            FOLIO_DICT_DIR = "${folioDict}/share/folio";

            buildPhase = ''
              runHook preBuild
              cargo build --offline --frozen --release --target wasm32-unknown-unknown -p folio-ui --bin folio-web
              cargo build --offline --frozen -p xtask
              runHook postBuild
            '';

            installPhase = ''
              runHook preInstall
              ./target/debug/xtask build-web \
                --prebuilt-wasm ./target/wasm32-unknown-unknown/release/folio-web.wasm \
                --out-dir "$out"
              runHook postInstall
            '';

            doInstallCheck = true;
            installCheckPhase = ''
              runHook preInstallCheck
              for req in \
                index.html \
                manifest.webmanifest \
                sw.js \
                folio_ui.js \
                folio_ui_bg.wasm \
                icon.svg \
                icon-192.png \
                icon-512.png \
                apple-touch-icon.png \
                assets/en.fst \
                assets/fonts/manifest.json; do
                if [ ! -s "$out/$req" ]; then
                  echo "ERROR: missing or empty web bundle artifact: $req" >&2
                  exit 1
                fi
              done
              fontCount=0
              while IFS= read -r fontName; do
                [ -n "$fontName" ] || continue
                if [ ! -s "$out/assets/fonts/$fontName" ]; then
                  echo "ERROR: manifest.json lists missing or empty font: $fontName" >&2
                  exit 1
                fi
                fontCount=$((fontCount + 1))
              done < <(sed -n 's/^[[:space:]]*"\([^"]*\)".*/\1/p' "$out/assets/fonts/manifest.json")
              if [ "$fontCount" -lt 1 ]; then
                echo "ERROR: assets/fonts/manifest.json has no bundled fonts" >&2
                exit 1
              fi
              runHook postInstallCheck
            '';

            meta = with pkgs.lib; {
              description = "Offline-ready WebAssembly (WebGPU + WebGL2 fallback) and PWA distribution for Folio";
              license = licenses.bsd0;
              platforms = platforms.unix;
            };
          };

          linuxPackages = pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux (
            let
              archLabel = if pkgs.stdenv.hostPlatform.isAarch64 then "aarch64" else "x86_64";
              runtime =
                nix-appimage.appimage-runtimes.${pkgs.stdenv.hostPlatform.system}.appimage-type2-runtime;
              runtimeLibDirs = pkgs.lib.makeLibraryPath (linuxRuntimeLibs ++ [ pkgs.glibc ]);

              appimage =
                pkgs.runCommand "Folio-${folioVersion}-${archLabel}.AppImage"
                  {
                    nativeBuildInputs = [
                      pkgs.patchelf
                      pkgs.squashfsTools
                      pkgs.glibc.bin
                      pkgs.binutils
                    ];
                  }
                  ''
                    set -euo pipefail

                    appdir="$TMPDIR/AppDir"
                    mkdir -p \
                      "$appdir/usr/bin" \
                      "$appdir/usr/lib" \
                      "$appdir/usr/share/folio/fonts" \
                      "$appdir/usr/share/folio/extensions" \
                      "$appdir/usr/share/applications" \
                      "$appdir/usr/share/icons/hicolor/scalable/apps" \
                      "$appdir/etc/ssl/certs" \
                      "$appdir/etc/fonts"

                    folioBin="${folio}/bin/.folio-wrapped"
                    if [ ! -f "$folioBin" ]; then
                      folioBin="${folio}/bin/folio"
                    fi

                    cp "$folioBin" "$appdir/usr/bin/folio"
                    chmod 0755 "$appdir/usr/bin/folio"

                    # Bundle compiled spellcheck dictionary, fonts, browser extension, CA certificates, desktop entry, and icon.
                    cp "${folio}/share/folio/en.fst" "$appdir/usr/share/folio/en.fst"
                    cp -rL "${bundledFonts}/share/fonts/." "$appdir/usr/share/folio/fonts/"
                    cp -rL "${folio}/share/folio/extensions/." "$appdir/usr/share/folio/extensions/"
                    cp -L "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt" "$appdir/etc/ssl/certs/ca-bundle.crt"
                    cp -L "${folio}/share/applications/folio.desktop" "$appdir/folio.desktop"
                    cp -L "${folio}/share/applications/folio.desktop" "$appdir/usr/share/applications/folio.desktop"
                    cp -L "${./assets/folio.svg}" "$appdir/folio.svg"
                    cp -L "${./assets/folio.svg}" "$appdir/.DirIcon"
                    cp -L "${./assets/folio.svg}" "$appdir/usr/share/icons/hicolor/scalable/apps/folio.svg"

                    cat > "$appdir/etc/fonts/fonts.conf" <<'EOF'
                    <?xml version="1.0"?>
                    <!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
                    <fontconfig>
                      <dir prefix="xdg">fonts</dir>
                      <dir>~/.local/share/fonts</dir>
                    </fontconfig>
                    EOF

                    # Bundle the dynamic linker (ld-linux-x86-64.so.2 or ld-linux-aarch64.so.1)
                    # so Folio runs cleanly across Linux distributions without userns/chroot.
                    interp=$(patchelf --print-interpreter "$folioBin")
                    cp -L "$interp" "$appdir/usr/lib/ld-linux.so"
                    chmod 0755 "$appdir/usr/lib/ld-linux.so"

                    bundle_so() {
                      local src="$1"
                      [ -e "$src" ] || return 0
                      local linkName real realBase
                      linkName=$(basename "$src")
                      real=$(readlink -f "$src")
                      realBase=$(basename "$real")

                      case "$linkName" in
                        ld-linux*.so*) return 0 ;;
                      esac
                      case "$realBase" in
                        ld-linux*.so*) return 0 ;;
                      esac

                      # Skip GNU ld linker scripts (such as libc.so) and copy only real ELF shared objects.
                      if ! readelf -h "$real" >/dev/null 2>&1; then
                        return 0
                      fi

                      if [ ! -e "$appdir/usr/lib/$realBase" ]; then
                        cp -L "$real" "$appdir/usr/lib/$realBase"
                        chmod 0755 "$appdir/usr/lib/$realBase"

                        local soname
                        soname=$(patchelf --print-soname "$real" 2>/dev/null || true)
                        if [ -n "$soname" ] && [ "$soname" != "$realBase" ] && [ ! -e "$appdir/usr/lib/$soname" ]; then
                          ln -s "$realBase" "$appdir/usr/lib/$soname"
                        fi

                        local deps dep
                        deps=$(LD_LIBRARY_PATH="${runtimeLibDirs}" ldd "$real" 2>/dev/null \
                          | awk '/=> \// { print $3 } /^\t\// { print $1 }' \
                          | sort -u || true)
                        for dep in $deps; do
                          bundle_so "$dep"
                        done
                      fi

                      if [ "$linkName" != "$realBase" ] && [ ! -e "$appdir/usr/lib/$linkName" ]; then
                        ln -s "$realBase" "$appdir/usr/lib/$linkName"
                      fi
                    }

                    # 1. Direct and transitive DT_NEEDED dependencies of folio.
                    for dep in $(LD_LIBRARY_PATH="${runtimeLibDirs}" ldd "$folioBin" \
                      | awk '/=> \// { print $3 } /^\t\// { print $1 }' \
                      | sort -u); do
                      bundle_so "$dep"
                    done

                    # 2. dlopen'd windowing, GPU loader, SQLite, D-Bus (rfd XDG portal), and glibc DNS/NSS libraries.
                    IFS=':' read -r -a libDirs <<< "${runtimeLibDirs}"
                    for dir in "''${libDirs[@]}"; do
                      [ -d "$dir" ] || continue
                      for so in "$dir"/*.so "$dir"/*.so.[0-9]*; do
                        [ -e "$so" ] || continue
                        base=$(basename "$so")
                        case "$base" in
                          libwayland-*.so*|libxkbcommon*.so*|libvulkan.so*|libGL*.so*|libEGL*.so*|libOpenGL.so*|libX11*.so*|libXcursor.so*|libXrandr.so*|libXi.so*|libsqlite3.so*|libdbus-1.so*|libnss_files.so*|libnss_dns.so*|libresolv.so*)
                            bundle_so "$so"
                            ;;
                        esac
                      done
                    done

                    # Strip /nix/store RPATH/RUNPATH from every bundled ELF so zero Nix store refs remain.
                    patchelf --remove-rpath "$appdir/usr/bin/folio"
                    for elf in "$appdir/usr/lib"/*.so*; do
                      [ -f "$elf" ] && [ ! -L "$elf" ] || continue
                      [ "$(basename "$elf")" = "ld-linux.so" ] && continue
                      patchelf --remove-rpath "$elf" 2>/dev/null || true
                    done

                    for elf in "$appdir/usr/bin/folio" "$appdir/usr/lib"/*.so*; do
                      [ -f "$elf" ] && [ ! -L "$elf" ] || continue
                      [ "$(basename "$elf")" = "ld-linux.so" ] && continue
                      if patchelf --print-rpath "$elf" 2>/dev/null | grep -q '/nix/store/'; then
                        echo "ERROR: $elf still has /nix/store RPATH" >&2
                        exit 1
                      fi
                    done

                    # Portable POSIX AppRun: zero user namespaces (works under Ubuntu 24.04 AppArmor),
                    # zero chroot, and zero LD_LIBRARY_PATH pollution of host child processes (xdg-open).
                    cat > "$appdir/AppRun" <<'EOF'
                    #!/bin/sh
                    set -eu
                    APPDIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
                    export FOLIO_FONT_DIR="''${FOLIO_FONT_DIR:-$APPDIR/usr/share/folio/fonts}"
                    export FOLIO_DICT_DIR="''${FOLIO_DICT_DIR:-$APPDIR/usr/share/folio}"
                    export FOLIO_EXTENSIONS_DIR="''${FOLIO_EXTENSIONS_DIR:-$APPDIR/usr/share/folio/extensions}"
                    export SSL_CERT_FILE="''${SSL_CERT_FILE:-$APPDIR/etc/ssl/certs/ca-bundle.crt}"
                    if [ -z "''${FONTCONFIG_FILE:-}" ] && [ ! -e /etc/fonts/fonts.conf ]; then
                      export FONTCONFIG_FILE="$APPDIR/etc/fonts/fonts.conf"
                    fi
                    exec "$APPDIR/usr/lib/ld-linux.so" \
                      --inhibit-cache \
                      --argv0 "''${ARGV0:-$0}" \
                      --library-path "$APPDIR/usr/lib''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}:/run/opengl-driver/lib:/usr/lib/x86_64-linux-gnu:/usr/lib/aarch64-linux-gnu:/usr/lib64:/usr/lib" \
                      "$APPDIR/usr/bin/folio" "$@"
                    EOF
                    chmod 0755 "$appdir/AppRun"

                    # Verify the self-contained AppDir executes cleanly with an empty environment.
                    env -i HOME="$TMPDIR" PATH="${pkgs.coreutils}/bin" "$appdir/AppRun" --version

                    runtimeSize=$(stat -L -c%s "${runtime}")
                    mksquashfs "$appdir" "$out" \
                      -offset "$runtimeSize" \
                      -comp zstd \
                      -Xcompression-level 12 \
                      -all-root \
                      -noappend
                    dd if="${runtime}" of="$out" conv=notrunc status=none
                    chmod 0755 "$out"
                  '';
            in
            {
              inherit appimage;
              release = appimage;
            }
          );

          darwinPackages = pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin (
            let
              macosApp = pkgs.stdenv.mkDerivation {
                pname = "folio-macos-app";
                version = folioVersion;
                dontUnpack = true;
                dontFixup = true;

                nativeBuildInputs = [
                  pkgs.darwin.cctools
                  pkgs.darwin.sigtool
                ];

                installPhase = ''
                  runHook preInstall

                  app="$out/Folio.app"
                  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/fonts" "$app/Contents/Resources/extensions" "$app/Contents/Frameworks"

                  # Copy the real Mach-O binary rather than the Nix wrapProgram bash script.
                  if [ -f "${folio}/bin/.folio-wrapped" ]; then
                    cp "${folio}/bin/.folio-wrapped" "$app/Contents/MacOS/folio"
                  else
                    cp "${folio}/bin/folio" "$app/Contents/MacOS/folio"
                  fi
                  chmod 0755 "$app/Contents/MacOS/folio"

                  # Bundle the compiled spellcheck FST, dereferenced bundled fonts, and browser extension.
                  # Folio resolves ../Resources/en.fst, ../Resources/fonts, and ../Resources/extensions relative to the executable.
                  cp "${folio}/share/folio/en.fst" "$app/Contents/Resources/en.fst"
                  cp -rL "${bundledFonts}/share/fonts/." "$app/Contents/Resources/fonts/"
                  cp -rL "${folio}/share/folio/extensions/." "$app/Contents/Resources/extensions/"

                  get_nix_rpaths() {
                    otool -l "$1" | awk '
                      /cmd LC_RPATH/ { in_rpath = 1; next }
                      in_rpath && /path / { print $2; in_rpath = 0 }
                    ' | grep '^/nix/store/' || true
                  }

                  # Recursively copy every /nix/store/*.dylib (direct or @rpath) into Contents/Frameworks/
                  # so Folio.app runs cleanly on any Apple Silicon Mac without Nix installed.
                  relocate_dylibs() {
                    local target="$1"
                    local rpaths deps dep resolved rel rp base dest
                    rpaths=$(get_nix_rpaths "$target")
                    deps=$(otool -L "$target" | tail -n +2 | awk '{print $1}')

                    for dep in $deps; do
                      resolved=""
                      case "$dep" in
                        /nix/store/*)
                          resolved="$dep"
                          ;;
                        @rpath/*)
                          rel="''${dep#@rpath/}"
                          for rp in $rpaths; do
                            if [ -e "$rp/$rel" ]; then
                              resolved="$rp/$rel"
                              break
                            fi
                          done
                          ;;
                        *)
                          continue
                          ;;
                      esac

                      if [ -z "$resolved" ]; then
                        echo "ERROR: could not resolve $dep for $target" >&2
                        exit 1
                      fi

                      base=$(basename "$resolved")
                      dest="$app/Contents/Frameworks/$base"
                      if [ ! -f "$dest" ]; then
                        cp -L "$resolved" "$dest"
                        chmod 0755 "$dest"
                        install_name_tool -id "@executable_path/../Frameworks/$base" "$dest"
                        relocate_dylibs "$dest"
                      fi
                      install_name_tool -change "$dep" "@executable_path/../Frameworks/$base" "$target"
                    done

                    for rp in $rpaths; do
                      install_name_tool -delete_rpath "$rp" "$target"
                    done
                  }

                  relocate_dylibs "$app/Contents/MacOS/folio"

                  # Fail the build if any Mach-O binary or rpath still references /nix/store.
                  for bin in "$app/Contents/MacOS/folio" "$app/Contents/Frameworks"/*.dylib; do
                    [ -e "$bin" ] || continue
                    if otool -L "$bin" | tail -n +2 | grep -q '/nix/store/'; then
                      echo "ERROR: $bin still links /nix/store:" >&2
                      otool -L "$bin" >&2
                      exit 1
                    fi
                    if [ -n "$(get_nix_rpaths "$bin")" ]; then
                      echo "ERROR: $bin still has /nix/store LC_RPATH:" >&2
                      get_nix_rpaths "$bin" >&2
                      exit 1
                    fi
                  done

                  rmdir "$app/Contents/Frameworks" 2>/dev/null || true

                  cat > "$app/Contents/Info.plist" <<EOF
                  <?xml version="1.0" encoding="UTF-8"?>
                  <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
                  <plist version="1.0">
                  <dict>
                    <key>CFBundleDevelopmentRegion</key>
                    <string>en</string>
                    <key>CFBundleExecutable</key>
                    <string>folio</string>
                    <key>CFBundleIdentifier</key>
                    <string>dev.alexispurslane.folio</string>
                    <key>CFBundleInfoDictionaryVersion</key>
                    <string>6.0</string>
                    <key>CFBundleName</key>
                    <string>Folio</string>
                    <key>CFBundlePackageType</key>
                    <string>APPL</string>
                    <key>CFBundleShortVersionString</key>
                    <string>${folioVersion}</string>
                    <key>CFBundleVersion</key>
                    <string>${folioVersion}</string>
                    <key>LSMinimumSystemVersion</key>
                    <string>13.0</string>
                    <key>NSHighResolutionCapable</key>
                    <true/>
                    <key>CFBundleDocumentTypes</key>
                    <array>
                      <dict>
                        <key>CFBundleTypeName</key>
                        <string>Markdown Document</string>
                        <key>CFBundleTypeRole</key>
                        <string>Editor</string>
                        <key>CFBundleTypeExtensions</key>
                        <array>
                          <string>md</string>
                          <string>markdown</string>
                          <string>folio</string>
                        </array>
                      </dict>
                    </array>
                  </dict>
                  </plist>
                  EOF

                  # Ad-hoc sign every Mach-O binary so Folio.app executes on Apple Silicon.
                  source "${pkgs.darwin.signingUtils}"
                  for lib in "$app/Contents/Frameworks"/*.dylib; do
                    [ -e "$lib" ] || continue
                    sign "$lib"
                  done
                  sign "$app/Contents/MacOS/folio"

                  # Verify the standalone bundle executes cleanly with an empty environment.
                  env -i HOME=/tmp PATH=/usr/bin:/bin "$app/Contents/MacOS/folio" --version

                  runHook postInstall
                '';

                meta = folio.meta // {
                  description = "Standalone macOS Folio.app application bundle";
                };
              };

              macosZip =
                pkgs.runCommand "Folio-${folioVersion}-aarch64-apple-darwin.app.zip"
                  {
                    nativeBuildInputs = [ pkgs.zip ];
                  }
                  ''
                    cd "${macosApp}"
                    zip -r -y -q "$out" Folio.app
                  '';
            in
            {
              macos-app = macosApp;
              macos-zip = macosZip;
              release = macosZip;
            }
          );
        in
        {
          inherit folio web;
          default = folio;
          bundled-fonts = bundledFonts;
          dict-sources = pkgs.symlinkJoin {
            name = "folio-dict-sources";
            paths = [
              pkgs.scowl
              pkgs.dictdDBs.wiktionary
            ];
          };
        }
        // linuxPackages
        // darwinPackages
      );

      apps = forAllSystems (
        pkgs:
        let
          mkReleaseApp =
            subcmd:
            let
              drv = pkgs.writeShellApplication {
                name = "folio-${subcmd}";
                runtimeInputs = [
                  pkgs.coreutils
                  pkgs.gh
                  pkgs.git
                  pkgs.gnugrep
                  pkgs.gnused
                ];
                text = ''
                  exec ${pkgs.bash}/bin/bash ${./scripts/nix-release.sh} ${subcmd} "$@"
                '';
              };
            in
            {
              type = "app";
              program = "${drv}/bin/folio-${subcmd}";
            };
        in
        {
          check = mkReleaseApp "check";
          check-linux = mkReleaseApp "check-linux";
          check-macos = mkReleaseApp "check-macos";
          check-android = mkReleaseApp "check-android";
          release = mkReleaseApp "release";
          release-tag = mkReleaseApp "release-tag";
          release-macos = mkReleaseApp "release-macos";
          release-android = mkReleaseApp "release-android";
        }
      );

      devShells = forAllSystems (
        pkgs:
        let
          inherit (mkCommon pkgs) linuxRuntimeLibs bundledFonts;
          devStdenv =
            if pkgs.stdenv.hostPlatform.isLinux then
              pkgs.stdenvAdapters.useMoldLinker pkgs.stdenv
            else
              pkgs.stdenv;
          rustTargets =
            if pkgs.stdenv.hostPlatform.isLinux then
              [
                "wasm32-unknown-unknown"
                "aarch64-linux-android"
                "x86_64-linux-android"
              ]
            else if pkgs.stdenv.hostPlatform.isDarwin then
              [
                "wasm32-unknown-unknown"
                "aarch64-apple-ios"
                "aarch64-apple-ios-sim"
              ]
            else
              [ "wasm32-unknown-unknown" ];
          rustToolchain = (pkgs.extend rust-overlay.overlays.default).rust-bin.stable."1.99.1".default.override {
            extensions = [
              "clippy"
              "rustfmt"
              "rust-analyzer"
            ];
            targets = rustTargets;
          };
          isX86Linux = pkgs.stdenv.hostPlatform.system == "x86_64-linux";
          androidCross =
            if isX86Linux then
              let
                androidPkgs = import nixpkgs {
                  system = "x86_64-linux";
                  config = {
                    allowUnfree = true;
                    android_sdk.accept_license = true;
                  };
                };
                androidComposition = androidPkgs.androidenv.composeAndroidPackages {
                  platformVersions = [ "36" ];
                  buildToolsVersions = [ "37.0.0" ];
                  includeNDK = true;
                  ndkVersions = [ "28.2.13676358" ];
                };
                ndkRoot = "${androidComposition.ndk-bundle}/libexec/android-sdk/ndk/28.2.13676358";
                ndkBin = "${ndkRoot}/toolchains/llvm/prebuilt/linux-x86_64/bin";
                ndkSysroot = "${ndkRoot}/toolchains/llvm/prebuilt/linux-x86_64/sysroot";
                # nixpkgs' wrapped rust-bindgen appends host glibc headers and NIX_CFLAGS_COMPILE,
                # which breaks Android cross-bindgen; dispatch on $TARGET so Android uses
                # rust-bindgen-unwrapped with the NDK sysroot while host builds keep glibc.
                androidCrossBindgen = pkgs.writeShellScriptBin "bindgen" ''
                  case "''${TARGET:-}" in
                    *-android*)
                      exec ${pkgs.rust-bindgen-unwrapped}/bin/bindgen "$@"
                      ;;
                    *)
                      exec ${pkgs.rust-bindgen}/bin/bindgen "$@"
                      ;;
                  esac
                '';
                mkAndroidTargetEnv =
                  {
                    androidAbi,
                    clangTriple,
                    ccSuffix,
                    cargoTarget,
                  }:
                  let
                    # NDK's android.toolchain.cmake defaults ANDROID_ABI to armeabi-v7a and
                    # ANDROID_PLATFORM to android-21 when unset; cmake-rs only forwards
                    # CMAKE_TOOLCHAIN_FILE_<target>, so wrap it per ABI at API 29.
                    cmakeToolchain = pkgs.writeText "android-${androidAbi}.toolchain.cmake" ''
                      if(NOT ANDROID_ABI)
                        set(ANDROID_ABI "${androidAbi}")
                      endif()
                      if(NOT ANDROID_PLATFORM)
                        set(ANDROID_PLATFORM "android-29")
                      endif()
                      include("${ndkRoot}/build/cmake/android.toolchain.cmake")
                    '';
                  in
                  {
                    "CC_${ccSuffix}" = "${ndkBin}/${clangTriple}29-clang";
                    "CXX_${ccSuffix}" = "${ndkBin}/${clangTriple}29-clang++";
                    "AR_${ccSuffix}" = "${ndkBin}/llvm-ar";
                    "RANLIB_${ccSuffix}" = "${ndkBin}/llvm-ranlib";
                    "CMAKE_TOOLCHAIN_FILE_${ccSuffix}" = "${cmakeToolchain}";
                    "BINDGEN_EXTRA_CLANG_ARGS_${ccSuffix}" = "--sysroot=${ndkSysroot}";
                    "CARGO_TARGET_${cargoTarget}_LINKER" = "${ndkBin}/${clangTriple}29-clang";
                    "CARGO_TARGET_${cargoTarget}_RUSTFLAGS" = "-C link-arg=-Wl,-z,max-page-size=16384";
                  };
              in
              {
                packages = [
                  androidComposition.androidsdk
                  pkgs.cmake
                  pkgs.ninja
                  androidCrossBindgen
                  pkgs.libclang
                ];
                env = {
                  ANDROID_HOME = "${androidComposition.androidsdk}/libexec/android-sdk";
                  ANDROID_SDK_ROOT = "${androidComposition.androidsdk}/libexec/android-sdk";
                  ANDROID_NDK_ROOT = ndkRoot;
                  ANDROID_NDK_HOME = ndkRoot;
                  AWS_LC_SYS_EXTERNAL_BINDGEN = "1";
                  LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";
                }
                // mkAndroidTargetEnv {
                  androidAbi = "arm64-v8a";
                  clangTriple = "aarch64-linux-android";
                  ccSuffix = "aarch64_linux_android";
                  cargoTarget = "AARCH64_LINUX_ANDROID";
                }
                // mkAndroidTargetEnv {
                  androidAbi = "x86_64";
                  clangTriple = "x86_64-linux-android";
                  ccSuffix = "x86_64_linux_android";
                  cargoTarget = "X86_64_LINUX_ANDROID";
                };
              }
            else
              {
                packages = [ ];
                env = { };
              };
        in
        {
          default = (pkgs.mkShell.override { stdenv = devStdenv; }) (
            {
              packages = [
                rustToolchain
                pkgs.cargo-nextest
                pkgs.cargo-llvm-cov
                pkgs.cargo-mutants
                pkgs.lld
                pkgs.wasm-bindgen-cli
                pkgs.binaryen
                pkgs.jdk21
                pkgs.pkg-config
                pkgs.sqlite
                pkgs.ffmpeg
                bundledFonts
              ]
              ++ linuxRuntimeLibs
              ++ androidCross.packages
              ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isDarwin [ pkgs.cmake ];

              CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_LINKER = "${pkgs.lld}/bin/wasm-ld";
              FOLIO_FONT_DIR = "${bundledFonts}/share/fonts";
              ICED_TEST_BACKEND = "tiny-skia";
              SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
              RUST_BACKTRACE = "1";
            }
            // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
              LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath linuxRuntimeLibs;
              WINIT_UNIX_BACKEND = "wayland";
            }
            // androidCross.env
            // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
              IPHONEOS_DEPLOYMENT_TARGET = "16.0";
            }
          );
        }
      );
    };
}
