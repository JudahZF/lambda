# Static React client with the Rust show mirror shared by desktop and browser.
{
  lib,
  makeRustPlatform,
  rustToolchain,
  wasm-bindgen-cli,
  stdenvNoCC,
  nodejs_22,
  pnpm_11,
  pnpmConfigHook,
  fetchPnpmDeps,
}:
let
  manifest = lib.importTOML ../Cargo.toml;
  inherit (manifest.workspace.package) version;
  rustPlatform = makeRustPlatform {
    cargo = rustToolchain;
    rustc = rustToolchain;
  };
  mirror = rustPlatform.buildRustPackage {
    pname = "lambda-console";
    inherit version;
    src = lib.fileset.toSource {
      root = ../.;
      fileset = lib.fileset.unions [
        ../Cargo.toml
        ../Cargo.lock
        ../apps
        ../crates
        ../tools
      ];
    };
    cargoLock = {
      lockFile = ../Cargo.lock;
      allowBuiltinFetchGit = true;
    };
    nativeBuildInputs = [ wasm-bindgen-cli ];
    doCheck = false;
    buildPhase = ''
      runHook preBuild
      bash tools/console-wasm.sh
      runHook postBuild
    '';
    installPhase = "cp -r web/src/wasm $out";
  };
in
stdenvNoCC.mkDerivation (finalAttrs: {
  pname = "lambda-web";
  inherit version;
  src = ../web;
  nativeBuildInputs = [
    nodejs_22
    pnpm_11
    (pnpmConfigHook.override { pnpm = pnpm_11; })
  ];
  pnpmDeps = fetchPnpmDeps {
    pnpm = pnpm_11;
    inherit (finalAttrs) pname src;
    fetcherVersion = 4;
    hash = "sha256-mjHiktAqvpOh+l5junJ69erXwBqi5az1rD6WZfmF82g=";
  };
  buildPhase = ''
    runHook preBuild
    cp -r ${mirror} src/wasm
    pnpm exec tsc --noEmit
    pnpm exec vite build
    runHook postBuild
  '';
  installPhase = "cp -r dist $out";
})
