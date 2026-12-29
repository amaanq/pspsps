{
  description = "Native multi-host system monitor over SSH";

  nixConfig = {
    extra-substituters = [ "https://ci.amaanq.com/projects/pspsps/nix-cache" ];
    extra-trusted-public-keys = [
      "ci.amaanq.com-1:nvZpUFAtJsa1V6q0l5SpCHzqDQSBan+ofJ5F6K+Zjv0="
    ];
  };

  outputs =
    { self, ... }@args:
    let
      inputs = (import ./.tack) { overrides = args.tackOverrides or { }; };
      inherit (inputs.nixpkgs) lib;

      eachSystem =
        f:
        lib.genAttrs (lib.systems.doubles.linux ++ lib.systems.doubles.darwin) (
          system:
          let
            pkgs = inputs.nixpkgs.legacyPackages.${system} or (import inputs.nixpkgs { inherit system; });
            fenix = inputs.fenix.packages.${system} or null;
          in
          f { inherit pkgs system fenix; }
        );

      manifest = (lib.importTOML ./Cargo.toml).package;
      hasWild = plat: plat.isLinux && (plat.isx86_64 || plat.isAarch64);
      hasQuicsh = plat: plat.isx86_64 || plat.isAarch64;

      pkgSrc = lib.fileset.toSource {
        root = ./.;
        fileset = lib.fileset.unions [
          ./.clippy.toml
          ./Cargo.lock
          ./Cargo.toml
          ./src
        ];
      };

      fmtSrc = lib.fileset.toSource {
        root = ./.;
        fileset = lib.fileset.unions [
          ./.cargo
          ./.clippy.toml
          ./.rustfmt.toml
          ./.tack
          ./.tombi.toml
          ./Cargo.toml
          ./flake.nix
          ./src
        ];
      };
    in
    {
      packages = eachSystem (
        { pkgs, fenix, ... }:
        let
          rustPlatform =
            if fenix != null then
              pkgs.makeRustPlatform { inherit (fenix.latest) cargo rustc; }
            else
              pkgs.rustPlatform;

          mkPkg =
            buildFeatures:
            rustPlatform.buildRustPackage {
              pname = manifest.name;
              inherit (manifest) version;
              src = pkgSrc;
              inherit buildFeatures;

              cargoLock.lockFile = ./Cargo.lock;

              nativeBuildInputs = lib.optionals (hasWild pkgs.stdenv.hostPlatform) [
                pkgs.clang
                pkgs.wild
              ];

              env = lib.optionalAttrs (hasWild pkgs.stdenv.hostPlatform) {
                RUSTFLAGS = "-Clinker=${pkgs.clang}/bin/${pkgs.clang.targetPrefix}clang -Clink-arg=--ld-path=wild";
              };

              meta = {
                inherit (manifest) description;
                homepage = manifest.repository;
                license = lib.licenses.mit;
                maintainers = [ lib.maintainers.amaanq ];
                mainProgram = manifest.name;
              };
            };

          pspsps = mkPkg [ ];
        in
        {
          inherit pspsps;
          default = pspsps;
        }
        // lib.optionalAttrs (hasQuicsh pkgs.stdenv.hostPlatform) {
          pspsps-quicsh = mkPkg [ "quicsh" ];
        }
      );

      devShells = eachSystem (
        {
          pkgs,
          system,
          fenix,
        }:
        {
          default = pkgs.mkShell {
            inputsFrom = [ self.packages.${system}.pspsps ];
            packages = [
              pkgs.nixfmt
              pkgs.tombi
              (
                if fenix != null then
                  fenix.complete.withComponents [
                    "cargo"
                    "clippy"
                    "rust-src"
                    "rustc"
                    "rustfmt"
                    "rust-analyzer"
                  ]
                else
                  pkgs.rustc
              )
            ];
          };
        }
      );

      checks = eachSystem (
        {
          pkgs,
          system,
          fenix,
        }:
        let
          pspsps = self.packages.${system}.pspsps;
          fmtTools =
            if fenix != null then
              [
                (fenix.latest.withComponents [
                  "cargo"
                  "rustfmt"
                ])
              ]
            else
              [
                pkgs.cargo
                pkgs.rustfmt
              ];
          clippy = if fenix != null then fenix.latest.clippy else pkgs.clippy;
        in
        {
          fmt =
            pkgs.runCommand "pspsps-fmt-check"
              {
                nativeBuildInputs = fmtTools ++ [
                  pkgs.nixfmt
                  pkgs.tombi
                ];
              }
              ''
                export XDG_CACHE_HOME="$TMPDIR"
                cd ${fmtSrc}
                cargo fmt --all -- --check
                tombi format --offline --check
                find . -name '*.nix' -exec nixfmt --check {} +
                touch $out
              '';

          clippy = pspsps.overrideAttrs (old: {
            pname = "pspsps-clippy";
            nativeBuildInputs = (old.nativeBuildInputs or [ ]) ++ [ clippy ];
            buildPhase = ''
              cargo clippy --all-targets --offline --locked -- -D warnings
              ${lib.optionalString (hasQuicsh pkgs.stdenv.hostPlatform) ''
                cargo clippy --all-targets --features quicsh --offline --locked -- -D warnings
              ''}
            '';
            doCheck = false;
            installPhase = "touch $out";
          });
        }
      );

      formatter = eachSystem ({ pkgs, ... }: pkgs.nixfmt);
    };
}
