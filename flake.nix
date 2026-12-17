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
      # The plug-in helpers must speak the protocol of the sp-rack-lane revision in Cargo.toml:
      # update this input when that revision changes.
      url = "github:JudahZF/superposition";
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
      # Superposition pins the Wine build: the Wine bridge and licences in the prefix depend on it.
      pinnedWine = system: superposition.inputs.nixpkgs.legacyPackages.${system}.wineWow64Packages.staging;
    in
    {
      packages = forLinux (
        pkgs:
        let
          x86 = pkgs.stdenv.hostPlatform.isx86_64;
          # Superposition's worker, scanner and Wine bridge.
          plugin-helpers = pkgs.callPackage ./nix/plugin-helpers.nix {
            rustToolchain = pkgs.rust-bin.stable."1.95.0".default.override {
              targets = [ "x86_64-pc-windows-gnu" ];
            };
            wine = pinnedWine pkgs.stdenv.hostPlatform.system;
            superposition = superposition.outPath;
          };
          lambda-engine = pkgs.callPackage ./nix/package.nix {
            rustToolchain = pkgs.rust-bin.stable."1.95.0".default;
            pluginHelpers = if x86 then plugin-helpers else null;
          };
          # The web client that the engine serves (`serve --web`).
          lambda-web = pkgs.callPackage ./nix/web.nix {
            rustToolchain = pkgs.rust-bin.stable."1.95.0".default.override {
              targets = [ "wasm32-unknown-unknown" ];
            };
          };
        in
        {
          inherit lambda-engine lambda-web;
          lambda-engine-tarball = pkgs.callPackage ./nix/tarball.nix { inherit lambda-engine; };
          default = lambda-engine;
        }
        // pkgs.lib.optionalAttrs x86 (
          { inherit plugin-helpers; }
          # The rack-test plug-ins, built from source.
          // pkgs.lib.filterAttrs (_: pkgs.lib.isDerivation) (pkgs.callPackage ./nix/test-plugins.nix { })
        )
      )
      // {
        # macOS: the native plug-in helpers and the native test plug-ins, for racks and their tests.
        aarch64-darwin =
          let
            pkgs = pkgsFor "aarch64-darwin";
            test-plugins = pkgs.callPackage ./nix/test-plugins.nix { };
          in
          {
            plugin-helpers = pkgs.callPackage ./nix/plugin-helpers.nix {
              rustToolchain = pkgs.rust-bin.stable."1.95.0".default;
              wine = null;
              superposition = superposition.outPath;
            };
            inherit (test-plugins) lambda-test-fx zam-comp;
          };
      };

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
          # Libraries that Tauri 3 + Chromium (CEF / GTK4) opens on Linux.
          guiLibs = with pkgs; [
            gtk4
            glib
            cairo
            pango
            gdk-pixbuf
            graphene
            atk
            at-spi2-atk
            nss
            nspr
            dbus
            cups
            libdrm
            mesa
            expat
            libxkbcommon
            wayland
            libGL
            libx11
            libxcomposite
            libxdamage
            libxext
            libxfixes
            libxrandr
            libxrender
            libxtst
            libxcursor
            libxi
            libxcb
            alsa-lib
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
                  targets = [
                    "aarch64-apple-darwin"
                    "wasm32-unknown-unknown"
                  ];
                })
                pkgs.pkg-config
                pkgs.wasm-bindgen-cli
                pkgs.cargo-deny
                pkgs.nodejs_22
                pkgs.pnpm_11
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
          # The plug-in tests (lambda-host tests/plugins_jack.rs) and the best_path rack run:
          # the pinned Wine, Xvfb, Superposition's helpers and the test plug-ins.
          plugins =
            let
              packages = self.packages.x86_64-linux;
              wine = pinnedWine "x86_64-linux";
              native = pkgs.linkFarm "lambda-test-vst3" [
                {
                  name = "ZamComp.vst3";
                  path = "${pkgs.zam-plugins}/lib/vst3/ZamComp.vst3";
                }
                {
                  name = "LambdaTestFx.vst3";
                  path = "${packages.lambda-test-fx}/lib/vst3/LambdaTestFx.vst3";
                }
              ];
              windows = pkgs.linkFarm "lambda-test-windows-vst3" [
                {
                  name = "LambdaTestFx.vst3";
                  path = "${packages.lambda-test-fx-windows}/lib/vst3/LambdaTestFx.vst3";
                }
                {
                  name = "ZamComp.vst3";
                  path = "${packages.zam-comp-windows}/lib/vst3/ZamComp.vst3";
                }
              ];
            in
            default.overrideAttrs (old: {
              nativeBuildInputs = old.nativeBuildInputs ++ [
                wine
                pkgs.xorg-server
              ];
              SUPERPOSITION_WINE = "${wine}/bin/wine";
              LAMBDA_PLUGIN_HELPERS = "${packages.plugin-helpers}/libexec/lambda";
              LAMBDA_TEST_VST3 = "${native}";
              LAMBDA_TEST_WINDOWS_VST3 = "${windows}";
            });
        }
        // pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "aarch64-darwin") {
          # The plug-in tests on macOS (lambda-host tests/plugins_paced.rs) and the best_path rack
          # run: Superposition's native helpers and the native test plug-ins. No Wine.
          plugins =
            let
              packages = self.packages.aarch64-darwin;
              native = pkgs.linkFarm "lambda-test-vst3" [
                {
                  name = "ZamComp.vst3";
                  path = "${packages.zam-comp}/lib/vst3/ZamComp.vst3";
                }
                {
                  name = "LambdaTestFx.vst3";
                  path = "${packages.lambda-test-fx}/lib/vst3/LambdaTestFx.vst3";
                }
              ];
            in
            default.overrideAttrs {
              LAMBDA_PLUGIN_HELPERS = "${packages.plugin-helpers}/libexec/lambda";
              LAMBDA_TEST_VST3 = "${native}";
            };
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
