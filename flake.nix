{
  description = "kicad-mcp: MCP server and command line for KiCad 10's IPC API";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      manifest = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package;
    in
    {
      # `pkgs.kicad-mcp`, built with the nixpkgs the overlay is applied to.
      overlays.default = final: _prev: {
        kicad-mcp = final.rustPlatform.buildRustPackage {
          pname = manifest.name;
          inherit (manifest) version;
          src = final.lib.fileset.toSource {
            root = ./.;
            fileset = final.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./build.rs
              ./src
              # KiCad's API definitions, compiled at build time (protox, no protoc)
              ./proto
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          meta = {
            inherit (manifest) description;
            license = final.lib.licenses.gpl3Plus;
            mainProgram = "kicad-mcp";
          };
        };
      };

      packages = forAllSystems (pkgs: {
        default = (self.overlays.default pkgs pkgs).kicad-mcp;
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            rust-analyzer
          ];
          # `cargo install --locked --path .` puts the binary in the workspace .bin/bin, on the
          # PATH through the workspace .envrc, when the shell opens in this directory.
          shellHook = ''
            if [ -d "$PWD/../../.bin" ]; then
              export CARGO_INSTALL_ROOT="$(realpath "$PWD/../../.bin")"
            fi
          '';
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
