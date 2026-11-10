# VST3 plug-ins for the rack tests, built from source (no prebuilt binaries):
#
# - lambda-test-fx: the fixture in tools/test-plugins (a pass-through that crashes, hangs or
#   changes its latency on command), native and for Windows (mingw-w64, run under Wine).
# - zam-comp-windows: ZamComp from zam-plugins, built for Windows with mingw-w64.
# - zam-comp (macOS): ZamComp from zam-plugins, native. Linux uses the zam-plugins package.
#
# All use the DPF that zam-plugins' source carries. On macOS the native bundles are built
# for the host (aarch64-darwin); the Windows builds are Linux only.
{
  lib,
  stdenv,
  pkgsCross,
  zam-plugins,
}:
let
  fixture = ../tools/test-plugins/lambda-test-fx;
  # Builds the DPF plug-in in `plugin` (copied to plugins/NAME next to dpf/) with `env`.
  dpfVst3 =
    {
      env,
      pname,
      name,
      plugin,
      windows,
      makeFlags ? [ ],
    }:
    env.mkDerivation {
      inherit pname;
      version = "1.0.0";
      src = zam-plugins.src;
      postUnpack = lib.optionalString (plugin != null) ''
        rm -rf "$sourceRoot/plugins/${name}"
        cp -r ${plugin} "$sourceRoot/plugins/${name}"
        chmod -R u+w "$sourceRoot/plugins/${name}"
      '';
      dontConfigure = true;
      enableParallelBuilding = true;
      makeFlags = [
        "-C"
        "plugins/${name}"
        "vst3"
        "NOOPT=true"
        "SKIP_STRIPPING=true"
      ]
      ++ lib.optionals windows [
        "WINDOWS=true"
        "CC=${env.cc.targetPrefix}gcc"
        "CXX=${env.cc.targetPrefix}g++"
      ]
      ++ makeFlags;
      installPhase = ''
        runHook preInstall
        mkdir -p $out/lib/vst3
        cp -r bin/${name}.vst3 $out/lib/vst3/
        runHook postInstall
      '';
      meta.platforms =
        if windows then lib.platforms.windows else lib.platforms.linux ++ lib.platforms.darwin;
    };
in
{
  lambda-test-fx = dpfVst3 {
    env = stdenv;
    pname = "lambda-test-fx";
    name = "LambdaTestFx";
    plugin = fixture;
    windows = false;
  };
  lambda-test-fx-windows = dpfVst3 {
    env = pkgsCross.mingwW64.stdenv;
    pname = "lambda-test-fx-windows";
    name = "LambdaTestFx";
    plugin = fixture;
    windows = true;
  };
  zam-comp-windows = dpfVst3 {
    env = pkgsCross.mingwW64.stdenv;
    pname = "zam-comp-windows";
    name = "ZamComp";
    plugin = null;
    windows = true;
  };
}
// lib.optionalAttrs stdenv.hostPlatform.isDarwin {
  zam-comp = dpfVst3 {
    env = stdenv;
    pname = "zam-comp";
    name = "ZamComp";
    plugin = null;
    windows = false;
  };
}
