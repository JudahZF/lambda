# A relocatable tarball of `lambda-engine` for Linux outside NixOS: the binary with the system
# loader and no Nix library paths, a systemd unit and a README.
{
  lib,
  stdenv,
  runCommand,
  patchelf,
  binutils,
  lambda-engine,
}:
let
  loader =
    {
      x86_64-linux = "/lib64/ld-linux-x86-64.so.2";
      aarch64-linux = "/lib/ld-linux-aarch64.so.1";
    }
    .${stdenv.hostPlatform.system};
  name = "lambda-engine-${lambda-engine.version}-${stdenv.hostPlatform.system}";
in
runCommand "${name}.tar.gz"
  {
    nativeBuildInputs = [
      patchelf
      binutils
    ];
  }
  ''
    mkdir -p ${name}/bin
    # On x86-64, also `lambda-engine-v3`, the build for a CPU with AVX2.
    install -m 0755 ${lambda-engine}/bin/lambda-engine* ${name}/bin/
    for binary in ${name}/bin/*; do
      patchelf --set-interpreter ${loader} --remove-rpath $binary
      # patchelf leaves the old strings as unused bytes; check the ELF headers that the loader reads.
      if readelf -d $binary | grep -q 'R.*PATH' \
        || ! readelf -l $binary | grep -qF '[Requesting program interpreter: ${loader}]'; then
        echo "$binary still loads from /nix/store" >&2
        exit 1
      fi
    done
    glibc=$(objdump -T ${name}/bin/* | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -n 1)
    libraries=$(readelf -d ${name}/bin/lambda-engine | sed -n 's/.*Shared library: \[\(.*\)\]/- `\1`/p')
    install -m 0644 ${./tarball/lambda-engine.service} ${name}/lambda-engine.service
    substitute ${./tarball/README.md} ${name}/README.md \
      --replace-fail @version@ ${lambda-engine.version} \
      --replace-fail @glibc@ "''${glibc#GLIBC_}" \
      --replace-fail @libraries@ "$libraries"
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -czf $out ${name}
  ''
