{
  description = "Folio: high-speed WYSIWYG Markdown focus writer with print typography and Firefox citation sync";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/c555305170f8bdcc9d420912c04cdf3d6d61d08c";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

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
            pkgs.fontconfig
            pkgs.sqlite
            pkgs.openssl
          ];

          bundledFonts = pkgs.symlinkJoin {
            name = "folio-bundled-fonts";
            paths = [
              pkgs.ia-writer-quattro
              pkgs.ia-writer-duospace
              pkgs.ia-writer-mono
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
          folioSrc = fs.toSource {
            root = ./.;
            fileset = fs.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
            ];
          };
          folio = pkgs.rustPlatform.buildRustPackage {
            pname = "folio";
            version = "0.1.0";
            src = folioSrc;

            # Single fixed-output vendor derivation (runs locally once instead of
            # dispatching 600+ per-crate unpack derivations over SSH to nix-rosetta).
            cargoHash = "sha256-6kmt2mneYrAo4fjMnFRSQiE+aHTZxssQsVax7+nYbhU=";

            # Heavy Rust workspace build: require big-parallel so low-power laptops
            # delegate compilation to remote builders instead of compiling locally.
            requiredSystemFeatures = [ "big-parallel" ];

            nativeBuildInputs = [
              pkgs.pkg-config
              pkgs.makeWrapper
            ]
            ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
              pkgs.copyDesktopItems
            ];

            buildInputs = [
              pkgs.aws-lc
              pkgs.sqlite
            ]
            ++ linuxRuntimeLibs;

            FOLIO_FONT_DIR = "${bundledFonts}/share/fonts";
            FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ bundledFonts ]; };
            ICED_TEST_BACKEND = "tiny-skia";
            SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";

            desktopItems = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
              (pkgs.makeDesktopItem {
                name = "folio";
                desktopName = "Folio";
                genericName = "Markdown Focus Writer";
                comment = "High-speed WYSIWYG Markdown focus writer with print typography and citation sync";
                exec = "folio %F";
                icon = "accessories-text-editor";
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
              dictBuilder=$(find target -maxdepth 3 -path '*/release/folio-dict-build' -type f | head -n 1)
              if [ -z "$dictBuilder" ]; then
                echo "folio-dict-build binary not found in target/" >&2
                exit 1
              fi
              mkdir -p "$TMPDIR/folio-dict"
              "$dictBuilder" \
                --scowl-dir "${pkgs.scowl}/share/dict" \
                --wiktionary-dz "${pkgs.dictdDBs.wiktionary}/share/dictd/wiktionary-en.dict.dz" \
                --output "$TMPDIR/folio-dict/en.fst"
              export FOLIO_DICT_DIR="$TMPDIR/folio-dict"
            '';

            postInstall = ''
              install -Dm644 "$TMPDIR/folio-dict/en.fst" "$out/share/folio/en.fst"
              rm -f "$out/bin/folio-dict-build"
            '';

            postFixup = ''
              wrapArgs=(
                --set-default FOLIO_FONT_DIR "${bundledFonts}/share/fonts"
                --set-default FOLIO_DICT_DIR "$out/share/folio"
                --set-default SSL_CERT_FILE "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
              )
              ${pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
                wrapArgs+=(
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
        in
        {
          inherit folio;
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
      );

      devShells = forAllSystems (
        pkgs:
        let
          inherit (mkCommon pkgs) linuxRuntimeLibs bundledFonts;
        in
        {
          default = pkgs.mkShell (
            {
              packages = [
                pkgs.rustc
                pkgs.cargo
                pkgs.clippy
                pkgs.rustfmt
                pkgs.rust-analyzer
                pkgs.cargo-nextest
                pkgs.cargo-llvm-cov
                pkgs.cargo-mutants
                pkgs.pkg-config
                pkgs.sqlite
                pkgs.openssl
                bundledFonts
              ]
              ++ linuxRuntimeLibs;

              FOLIO_FONT_DIR = "${bundledFonts}/share/fonts";
              ICED_TEST_BACKEND = "tiny-skia";
              SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
              RUST_BACKTRACE = "1";
            }
            // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
              LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath linuxRuntimeLibs;
              WINIT_UNIX_BACKEND = "wayland";
            }
          );
        }
      );
    };
}
