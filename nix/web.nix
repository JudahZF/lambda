# The Lambda web client (`web/`): a Vite static bundle (index.html, assets/*, fonts/*)
# served by `lambda-engine serve --web DIR` and embedded by the Tauri 3 + CEF desktop app.
{
  lib,
  stdenvNoCC,
  nodejs_22,
  # The version that `packageManager` in web/package.json pins: another one tries to download it,
  # and the sandbox has no network.
  pnpm_11,
  fetchPnpmDeps,
  pnpmConfigHook,
}:
let
  manifest = lib.importTOML ../Cargo.toml;
in
stdenvNoCC.mkDerivation (finalAttrs: {
  pname = "lambda-web";
  inherit (manifest.workspace.package) version;
  src = ../web;
  nativeBuildInputs = [
    nodejs_22
    pnpm_11
    pnpmConfigHook
  ];
  # Update the hash when web/pnpm-lock.yaml changes.
  pnpmDeps = fetchPnpmDeps {
    inherit (finalAttrs) pname version src;
    pnpm = pnpm_11;
    fetcherVersion = 4;
    hash = "sha256-mjHiktAqvpOh+l5junJ69erXwBqi5az1rD6WZfmF82g=";
  };
  buildPhase = ''
    runHook preBuild
    pnpm build
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r dist/. $out/
    runHook postInstall
  '';
})
