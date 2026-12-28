{
  description = "memvault: Obsidian + Tantivy + SQLite FTS5 + Datalog + Temporal Zoom Tree AI memory workbench";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
      in
      {
        devShells.default = pkgs.mkShell {
          buildInputs = with pkgs; [
            rustc
            cargo
            rustfmt
            clippy
            pkg-config
            sqlite
          ];
        };

        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "memvault";
          version = "0.4.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
        };
      });
}
