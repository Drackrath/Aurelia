{ inputs, ... }:
{
  perSystem =
    {
      config,
      pkgs,
      lib,
      ...
    }:
    let
      toolchain = pkgs.rust-bin.fromRustupToolchainFile ../rust-toolchain.toml;
      craneLib = (inputs.crane.mkLib pkgs).overrideToolchain toolchain;

      # Only what cargo reads; README/CI edits don't rebuild.
      src = lib.fileset.toSource {
        root = ../.;
        fileset = lib.fileset.unions [
          (craneLib.fileset.commonCargoSources ../.)
          # Fixtures (jpg, bin, snapshots) beside the Rust files.
          ../src
          ../tests
          ../.cargo
          ../assets
          ../proto
          ../deny.toml
        ];
      };

      commonArgs = {
        inherit src;
        strictDeps = true;
        # aws-lc-sys (rustls crypto backend).
        nativeBuildInputs = [
          pkgs.cmake
          pkgs.perl
          pkgs.pkg-config
          pkgs.rustPlatform.bindgenHook
        ];
        buildInputs = [
          pkgs.bzip2
          pkgs.xz
          pkgs.zstd
        ]
        ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.dbus ];
        AWS_LC_SYS_USE_SYSTEM = 0;
      };

      # Built once, reused by every check below.
      cargoArtifacts = craneLib.buildDepsOnly commonArgs;

      aurelia = craneLib.buildPackage (
        commonArgs
        // {
          inherit cargoArtifacts;
          pname = "aurelia";
          # Tests run in checks.nextest.
          doCheck = false;
          meta = {
            description = "CLI Steam launcher";
            homepage = "https://github.com/Drackrath/Aurelia";
            license = lib.licenses.gpl3Plus;
            mainProgram = "aurelia";
            platforms = lib.platforms.unix;
          };
        }
      );
    in
    {
      packages = {
        inherit aurelia;
        default = aurelia;
      };

      checks = {
        inherit aurelia;

        clippy = craneLib.cargoClippy (
          commonArgs
          // {
            inherit cargoArtifacts;
            cargoClippyExtraArgs = "--all-targets -- --deny warnings";
          }
        );

        doc = craneLib.cargoDoc (
          commonArgs
          // {
            inherit cargoArtifacts;
            cargoDocExtraArgs = "--no-deps";
            RUSTDOCFLAGS = "--deny warnings";
          }
        );

        nextest = craneLib.cargoNextest (
          commonArgs
          // {
            inherit cargoArtifacts;
            cargoNextestExtraArgs = "--no-fail-fast";
            # reqwest's rustls verifier wants a system trust store, even for offline mocks.
            nativeCheckInputs = [ pkgs.cacert ];
          }
        );

        # Advisories need the network, so they use the pinned advisory-db instead.
        deny = craneLib.cargoDeny (
          commonArgs
          // {
            cargoDenyChecks = "bans licenses sources";
          }
        );

        audit = craneLib.cargoAudit {
          inherit src;
          inherit (inputs) advisory-db;
        };

        typos = pkgs.runCommandLocal "aurelia-typos" { nativeBuildInputs = [ pkgs.typos ]; } ''
          cd ${../.}
          typos
          touch $out
        '';

        # Cargo.toml denies the lint; CI also rejects allow/expect for it.
        no-too-many-arguments = pkgs.runCommandLocal "aurelia-no-too-many-arguments" { } ''
          cd ${src}
          if grep -rn too_many_arguments src tests build.rs; then
            echo "Group the arguments into a struct instead of allowing clippy::too_many_arguments"
            exit 1
          fi
          touch $out
        '';
      };

      treefmt = {
        projectRootFile = "flake.nix";
        programs.nixfmt.enable = true;
        programs.rustfmt = {
          enable = true;
          package = toolchain;
        };
      };

      devShells.default = craneLib.devShell {
        inputsFrom = [ aurelia ];
        checks = config.checks;
        packages = [
          pkgs.cargo-deny
          pkgs.cargo-nextest
          pkgs.typos
          config.treefmt.build.wrapper
        ]
        # Broken on Darwin in nixpkgs; .deb packaging is Linux-only anyway.
        ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.cargo-deb ];
        inherit (commonArgs) AWS_LC_SYS_USE_SYSTEM;
      };
    };
}
