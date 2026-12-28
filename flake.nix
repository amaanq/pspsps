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
          packageName = "swarm";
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
        in
        {
          swarm = rustPlatform.buildRustPackage {
            pname = packageName;
            src = ./.;
            version = "0.1.0";

            cargoLock.lockFile = ./Cargo.lock;

            nativeBuildInputs = optionals (hasWild pkgs.stdenv.hostPlatform) [
              pkgs.clang
              pkgs.wild
            ];

            env = lib.optionalAttrs (hasWild pkgs.stdenv.hostPlatform) {
              RUSTFLAGS = "-Clinker=${pkgs.clang}/bin/${pkgs.clang.targetPrefix}clang -Clink-arg=--ld-path=wild";
            };

            meta = {
              description = "Native multi-host system monitor over SSH";
              homepage = "https://github.com/amaanq/swarm";
              license = lib.licenses.mit;
              maintainers = [ lib.maintainers.amaanq ];
              mainProgram = packageName;
            };
          };

          default = self.packages.${system}.swarm;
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
