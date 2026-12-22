# The headless engine, `lambda-engine`, for Linux.
{
  lib,
  makeRustPlatform,
  rustToolchain,
  pkg-config,
  alsa-lib,
  jack2,
  # Superposition's plug-in helpers (nix/plugin-helpers.nix), or null for no plug-ins.
  pluginHelpers ? null,
  # Compiler flags, for example `-C target-cpu=x86-64-v3`.
  RUSTFLAGS ? "",
  # This package built for x86-64-v3, or null. The engine runs it in its own place on a CPU with
  # AVX2 (apps/lambda-engine/src/cpu.rs).
  v3 ? null,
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
  inherit RUSTFLAGS;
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
    # Tunnel, Superposition, quanta-audio-io and quanta-aes67 are git dependencies on public
    # remotes. The evaluator fetches them at the revisions in Cargo.lock, so no hash is kept here.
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
  ''
  + lib.optionalString (v3 != null) ''
    install -m 0755 ${lib.getExe v3} $out/bin/lambda-engine-v3
  ''
  # The engine finds the plug-in helpers at ../libexec/lambda (lambda-host `plugins::helper_dir`).
  + lib.optionalString (pluginHelpers != null) ''
    mkdir -p $out/libexec
    ln -s ${pluginHelpers}/libexec/lambda $out/libexec/lambda
  '';
  meta = {
    description = "Headless Lambda engine";
    mainProgram = "lambda-engine";
    platforms = lib.platforms.linux;
  };
}
