{
  description = "Native multi-host system monitor over SSH";

  outputs =
    { self, ... }@args:
    let
      inputs = (import ./.tack) { overrides = args.tackOverrides or { }; };
      inherit (inputs.nixpkgs) lib;
      inherit (lib) genAttrs optionals;

      eachSystem =
        f:
        genAttrs (lib.systems.doubles.linux ++ lib.systems.doubles.darwin) (
          system: f (inputs.nixpkgs.legacyPackages.${system} or (import inputs.nixpkgs { inherit system; }))
        );

      hasFenix = system: inputs.fenix.packages ? ${system};
      hasWild = plat: plat.isLinux && (plat.isx86_64 || plat.isAarch64);
    in
    {
      packages = eachSystem (
        pkgs:
        let
          packageName = "pspsps";
          inherit (pkgs.stdenv.hostPlatform) system;
          rustPlatform =
            if hasFenix system then
              let
                fenixPkgs = inputs.fenix.packages.${system};
              in
              pkgs.makeRustPlatform {
                inherit (fenixPkgs.latest) cargo rustc;
              }
            else
              pkgs.rustPlatform;
          mkPspsps =
            {
              buildFeatures ? [ ],
            }:
            rustPlatform.buildRustPackage {
              pname = packageName;
              src = ./.;
              version = "0.2.0";
              inherit buildFeatures;

              cargoLock = {
                lockFile = ./Cargo.lock;
                outputHashes = {
                  "quicsh-0.1.0" = "sha256-39SGXf4yIJvg7tcpnWUb07cyQNnUqtZSCXx+4en5nH8=";
                };
              };

              nativeBuildInputs = optionals (hasWild pkgs.stdenv.hostPlatform) [
                pkgs.clang
                pkgs.wild
              ];

              env = lib.optionalAttrs (hasWild pkgs.stdenv.hostPlatform) {
                RUSTFLAGS = "-Clinker=${pkgs.clang}/bin/${pkgs.clang.targetPrefix}clang -Clink-arg=--ld-path=wild";
              };

              meta = {
                description = "Native multi-host system monitor over SSH";
                homepage = "https://github.com/amaanq/pspsps";
                license = lib.licenses.mit;
                maintainers = [ lib.maintainers.amaanq ];
                mainProgram = packageName;
              };
            };
        in
        {
          pspsps = mkPspsps { };
          pspsps-quicsh = mkPspsps { buildFeatures = [ "quicsh" ]; };
          default = self.packages.${system}.pspsps;
        }
      );

      devShells = eachSystem (
        pkgs:
        let
          inherit (pkgs.stdenv.hostPlatform) system;
          toolchain =
            if hasFenix system then
              inputs.fenix.packages.${system}.complete.withComponents [
                "cargo"
                "clippy"
                "rust-src"
                "rustc"
                "rustfmt"
                "rust-analyzer"
              ]
            else
              pkgs.rustc;
        in
        {
          default = pkgs.mkShell {
            packages = [
              pkgs.nixfmt
              pkgs.tombi
              toolchain
            ]
            ++ optionals (hasWild pkgs.stdenv.hostPlatform) [
              pkgs.clang
              pkgs.wild
            ];
          };
        }
      );
    };
}
