# The headless engine, `lambda-engine`, for Linux.
{
  lib,
  makeRustPlatform,
  rustToolchain,
  pkg-config,
  alsa-lib,
  jack2,
}:
let
  rustPlatform = makeRustPlatform {
    cargo = rustToolchain;
    rustc = rustToolchain;
  };
  manifest = lib.importTOML ../Cargo.toml;
in
rustPlatform.buildRustPackage {
  pname = "lambda-engine";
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
    # Tunnel, quanta-audio-io and quanta-aes67 are git dependencies on SSH remotes. The evaluator
    # fetches them with your git and SSH agent, at the revisions in Cargo.lock.
    allowBuiltinFetchGit = true;
  };
  cargoBuildFlags = [
    "-p"
    "lambda-engine-bin"
  ];
  # The workspace tests run in the dev shell (README); the VM test checks the service.
  doCheck = false;
  nativeBuildInputs = [ pkg-config ];
  buildInputs = [
    alsa-lib
    jack2
  ];
  # The jack crate opens libjack.so.0 at run time, so the fixup removes JACK from the RUNPATH. The
  # NixOS module sets LD_LIBRARY_PATH to the library of the JACK server that runs, which comes
  # first.
  postFixup = ''
    patchelf --add-rpath ${lib.getLib jack2}/lib $out/bin/lambda-engine
  '';
  meta = {
    description = "Headless Lambda engine";
    mainProgram = "lambda-engine";
    platforms = lib.platforms.linux;
  };
}
