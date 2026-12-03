# The Lambda web client (`web/`): a Vite static bundle (index.html, assets/*, fonts/*)
# served by `lambda-engine serve --web DIR` and embedded by the Tauri 3 + CEF desktop app.
{
  lib,
  stdenvNoCC,
  nodejs_22,
  pnpm,
}:
let
  manifest = lib.importTOML ../Cargo.toml;
in
stdenvNoCC.mkDerivation {
  pname = "lambda-web";
  inherit (manifest.workspace.package) version;
  src = ../web;
  nativeBuildInputs = [
    nodejs_22
    pnpm
  ];
  buildPhase = ''
    runHook preBuild
    if [ -d dist ] && [ -f dist/index.html ]; then
      echo "Using prebuilt web/dist bundle"
    else
      pnpm build
    fi
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r dist/. $out/
    runHook postInstall
  '';
}
