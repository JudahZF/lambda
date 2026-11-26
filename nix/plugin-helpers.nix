# Superposition's plug-in helpers for the Lambda engine, built from the Superposition source
# (product plan section 04: Lambda ships them, it does not copy them):
#
#   $out/libexec/lambda/sp-plugin-worker, sp-plugin-scanner         native helpers
#   $out/libexec/lambda/sp-ivshmem-server                           Linux: a VM port's server
#   $out/libexec/lambda/windows/sp-plugin-worker.exe, ...scanner.exe   Windows helpers (Wine, VM)
#   $out/libexec/lambda/windows/sp-vm-agent.exe                      the VM's guest agent
#   $out/libexec/lambda/wine-bridge/x86_64-{windows,unix}/sp_wine_bridge.*   the Wine bridge
#   $out/libexec/lambda/sp-window-streamer                              Linux: the editor window stream
#
# The layout is the one Superposition's `cargo xtask windows-helpers` writes; lambda-host finds it
# beside the binary (`plugins::helper_dir`). The bridge is built against the pinned Wine, which
# must be the Wine that runs it. On macOS only the native helpers are built (no Wine, no
# streamer: a macOS editor is the worker's own window). The streamer speaks X11 through x11rb's
# pure-Rust connection, so it needs no library beyond what the worker already links.
{
  lib,
  stdenv,
  rustPlatform,
  rustToolchain,
  pkgsCross,
  pkg-config,
  libxcb,
  wine,
  superposition,
}:
let
  # Linux also builds the Windows helpers and the Wine bridge.
  linux = stdenv.hostPlatform.isLinux;
  mingw = pkgsCross.mingwW64;
  vendor = rustPlatform.importCargoLock {
    lockFile = "${superposition}/Cargo.lock";
    # Superposition's lock also holds Tunnel and quanta-audio-io (git, SSH remotes). The
    # helpers do not use them, but the vendor step fetches every locked package.
    allowBuiltinFetchGit = true;
  };
  helpers = [
    "-p"
    "sp-plugin-worker"
    "-p"
    "sp-plugin-scanner"
  ];
  # The native build also has the window streamer on Linux, and the port server of the
  # Windows plug-in VM (plans/2026-11-06-windows-plugin-vm.html).
  native = helpers ++ lib.optionals linux [
    "-p"
    "sp-window-streamer"
    "-p"
    "sp-ivshmem"
  ];
  # The Windows build also has the VM's guest agent.
  windowsHelpers = helpers ++ [
    "-p"
    "sp-vm-agent"
  ];
in
stdenv.mkDerivation {
  pname = "superposition-plugin-helpers";
  version = "0.1.0";
  src = superposition;
  nativeBuildInputs = [
    rustToolchain
    pkg-config
  ]
  # x86_64-w64-mingw32-dlltool for windows-sys, without the cross wrapper's setup hooks.
  ++ lib.optionals linux [ mingw.buildPackages.binutils-unwrapped ];
  buildInputs = lib.optionals linux [ libxcb ];
  configurePhase = ''
    runHook preConfigure
    mkdir -p .cargo
    sed 's|directory = "cargo-vendor-dir"|directory = "${vendor}"|' \
      ${vendor}/.cargo/config.toml > .cargo/config.toml
    runHook postConfigure
  '';
  buildPhase = ''
    runHook preBuild
    export CARGO_HOME=$PWD/.cargo-home
  ''
  # macOS: the worker's wake code uses `@available`, whose runtime check
  # (`__isPlatformVersionAtLeast`) is in the compiler's runtime library. Rust links
  # without the compiler's default libraries, so name it.
  + lib.optionalString stdenv.hostPlatform.isDarwin ''
    export RUSTFLAGS="-C link-arg=$(cc -print-libgcc-file-name)"
  ''
  + ''
    cargo build --offline --release ${lib.escapeShellArgs native}
  ''
  + lib.optionalString linux ''
    export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=${mingw.stdenv.cc}/bin/x86_64-w64-mingw32-gcc
    export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-L native=${mingw.windows.pthreads}/lib -L native=${mingw.windows.mcfgthreads}/lib"
    cargo build --offline --release --target x86_64-pc-windows-gnu ${lib.escapeShellArgs windowsHelpers}
    # The Wine bridge, as `cargo xtask wine-bridge` builds it.
    source=crates/sp-shared-memory-os/wine
    mkdir -p bridge/x86_64-windows bridge/x86_64-unix
    ${mingw.stdenv.cc}/bin/x86_64-w64-mingw32-gcc \
      -L${mingw.windows.pthreads}/lib -L${mingw.windows.mcfgthreads}/lib \
      -O2 -shared -o bridge/x86_64-windows/sp_wine_bridge.dll \
      -I${wine}/include/wine/windows -I${wine}/include \
      $source/sp_wine_bridge_pe.c \
      -L${wine}/lib/wine/x86_64-windows -lwinecrt0 -lntdll -lkernel32
    ${wine}/bin/winebuild --builtin bridge/x86_64-windows/sp_wine_bridge.dll
    $CC -O2 -shared -fPIC -Wall -Werror -o bridge/x86_64-unix/sp_wine_bridge.so \
      $source/sp_wine_bridge_unix.c
  ''
  + ''
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    dir=$out/libexec/lambda
  ''
  + (
    if linux then
      ''
        mkdir -p $dir/windows $dir/wine-bridge
        install -m755 target/release/sp-plugin-worker target/release/sp-plugin-scanner \
          target/release/sp-window-streamer target/release/sp-ivshmem-server $dir/
        install -m755 target/x86_64-pc-windows-gnu/release/sp-plugin-worker.exe \
          target/x86_64-pc-windows-gnu/release/sp-plugin-scanner.exe \
          target/x86_64-pc-windows-gnu/release/sp-vm-agent.exe $dir/windows/
        cp -r bridge/x86_64-windows bridge/x86_64-unix $dir/wine-bridge/
      ''
    else
      ''
        mkdir -p $dir
        install -m755 target/release/sp-plugin-worker target/release/sp-plugin-scanner $dir/
      ''
  )
  + ''
    runHook postInstall
  '';
  # PE files are not ELF: keep patchelf and strip off the Windows helpers and the bridge DLL.
  dontStrip = true;
  meta = {
    description = "Superposition's plug-in worker, scanner and Wine bridge, for the Lambda engine";
    platforms = [
      "x86_64-linux"
      "aarch64-darwin"
    ];
  };
}
