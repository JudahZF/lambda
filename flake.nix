{
  description = "Lambda development environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    # The appliance module extends Superposition's module. Superposition keeps its own nixpkgs:
    # it pins the Wine build.
    superposition = {
      url = "git+ssh://git@origin.cursor.com/judahzf/superposition.git";
      inputs.rust-overlay.follows = "rust-overlay";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      superposition,
      ...
    }:
    let
      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      pkgsFor =
        system:
        import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f (pkgsFor system));
      # The engine package and the appliance are Linux only.
      forLinux =
        f:
        nixpkgs.lib.genAttrs (nixpkgs.lib.remove "aarch64-darwin" systems) (
          system: f (pkgsFor system)
        );
    in
    {
      packages = forLinux (pkgs: rec {
        lambda-engine = pkgs.callPackage ./nix/package.nix {
          rustToolchain = pkgs.rust-bin.stable."1.95.0".default;
        };
        lambda-engine-tarball = pkgs.callPackage ./nix/tarball.nix { inherit lambda-engine; };
        default = lambda-engine;
      });

      # The Lambda appliance: services.lambda-engine. See nix/nixos-module.nix.
      nixosModules.default = import ./nix/nixos-module.nix {
        superpositionModule = superposition.nixosModules.default;
        packagesFor = system: self.packages.${system};
      };

      checks.x86_64-linux =
        let
          pkgs = nixpkgs.legacyPackages.x86_64-linux;
        in
        {
          appliance = pkgs.testers.runNixOSTest (
            import ./nix/vm-test.nix { module = self.nixosModules.default; }
          );
          inherit (self.packages.x86_64-linux) lambda-engine-tarball;
        };

      devShells = forAllSystems (
        pkgs:
        let
          # Libraries that eframe opens at run time on Linux.
          guiLibs = with pkgs; [
            libxkbcommon
            wayland
            libGL
            libx11
            libxcursor
            libxrandr
            libxi
          ];
          default = pkgs.mkShell {
            packages =
              [
                (pkgs.rust-bin.stable."1.95.0".default.override {
                  extensions = [
                    "clippy"
                    "rustfmt"
                    "rust-src"
                  ];
                  # Type-checks the macOS backends from Linux.
                  targets = [ "aarch64-apple-darwin" ];
                })
                pkgs.pkg-config
              ]
              ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux (
                [
                  pkgs.alsa-lib # MIDI (midir)
                  pkgs.jack2 # JACK library, and jackd for dummy-driver tests
                  pkgs.pipewire.jack # pw-jack: run on a PipeWire desktop through its JACK library
                ]
                ++ guiLibs
              );
            # Keep ALSA and the linker on the same Nix libc on Linux.
            RUSTFLAGS = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux
              "-L native=${pkgs.stdenv.cc.libc}/lib";
            LD_LIBRARY_PATH = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux (
              pkgs.lib.makeLibraryPath (guiLibs ++ [ pkgs.jack2 ])
            );
          };
        in
        {
          inherit default;
          # The AES67 end-to-end tests (lambda-host tests/aes67_gstreamer.rs):
          # GStreamer as the software AES67 peer, with its Python bindings
          # (GI_TYPELIB_PATH), and linuxptp as another grandmaster.
          aes67 = default.overrideAttrs (old: {
            nativeBuildInputs = old.nativeBuildInputs ++ [
              pkgs.gobject-introspection
              (pkgs.python3.withPackages (ps: [
                ps.pygobject3
                ps.gst-python
              ]))
              pkgs.linuxptp
              pkgs.iproute2
              pkgs.util-linux
            ];
            buildInputs =
              (old.buildInputs or [ ])
              ++ (with pkgs.gst_all_1; [
                gstreamer
                gst-plugins-base
                gst-plugins-good
              ]);
          });
        }
        // pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
          # The Android check of lambda-client:
          # `nix develop .#android -c cargo check -p lambda-client --target aarch64-linux-android`.
          # The NDK is unfree; this shell accepts the Android SDK licence for it.
          android =
            let
              ndk =
                (import nixpkgs {
                  system = "x86_64-linux";
                  config = {
                    allowUnfree = true;
                    android_sdk.accept_license = true;
                  };
                }).androidenv.androidPkgs.ndk-bundle;
              bin = "${ndk}/libexec/android-sdk/ndk-bundle/toolchains/llvm/prebuilt/linux-x86_64/bin";
              # API level 26 (Android 8.0) for this check. The tablet app sets its own minimum.
              clang = "${bin}/aarch64-linux-android26-clang";
            in
            pkgs.mkShell {
              packages = [
                (pkgs.rust-bin.stable."1.95.0".default.override {
                  extensions = [
                    "clippy"
                    "rustfmt"
                  ];
                  targets = [ "aarch64-linux-android" ];
                })
              ];
              CC_aarch64_linux_android = clang;
              AR_aarch64_linux_android = "${bin}/llvm-ar";
              CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = clang;
            };
        }
      );
    };
}
