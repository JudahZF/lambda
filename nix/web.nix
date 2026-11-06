# The web client, `apps/lambda-web`: a directory with index.html, main.js and the
# wasm-bindgen output, for `lambda-engine serve --web DIR`.
{
  lib,
  makeRustPlatform,
  rustToolchain,
  wasm-bindgen-cli,
}:
let
  rustPlatform = makeRustPlatform {
    cargo = rustToolchain;
    rustc = rustToolchain;
  };
  manifest = lib.importTOML ../Cargo.toml;
in
rustPlatform.buildRustPackage {
  pname = "lambda-web";
  inherit (manifest.workspace.package) version;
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
  # wasm-bindgen-cli must be the version of the wasm-bindgen crate (apps/lambda-web/Cargo.toml).
  nativeBuildInputs = [ wasm-bindgen-cli ];
  doCheck = false;
  buildPhase = ''
    runHook preBuild
    cargo build --offline --release -p lambda-web --target wasm32-unknown-unknown
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    mkdir -p $out
    wasm-bindgen --target web --no-typescript --out-name lambda_web --out-dir $out \
      target/wasm32-unknown-unknown/release/lambda-web.wasm
    cp apps/lambda-web/index.html apps/lambda-web/main.js $out/
    runHook postInstall
  '';
}
