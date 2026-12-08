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
    in
    {
      devShells = forAllSystems (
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
          default = pkgs.mkShell {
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
            RUST_BACKTRACE = "1";
          }
          // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath linuxRuntimeLibs;
            WINIT_UNIX_BACKEND = "wayland";
          };
        }
      );
    };
}
