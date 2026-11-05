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
    install -m 0755 ${lib.getExe lambda-engine} ${name}/bin/lambda-engine
    patchelf --set-interpreter ${loader} --remove-rpath ${name}/bin/lambda-engine
    # patchelf leaves the old strings as unused bytes; check the ELF headers that the loader reads.
    if readelf -d ${name}/bin/lambda-engine | grep -q 'R.*PATH' \
      || ! readelf -l ${name}/bin/lambda-engine | grep -qF '[Requesting program interpreter: ${loader}]'; then
      echo "the binary still loads from /nix/store" >&2
      exit 1
    fi
    glibc=$(objdump -T ${name}/bin/lambda-engine | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -n 1)
    libraries=$(readelf -d ${name}/bin/lambda-engine | sed -n 's/.*Shared library: \[\(.*\)\]/- `\1`/p')
    install -m 0644 ${./tarball/lambda-engine.service} ${name}/lambda-engine.service
    substitute ${./tarball/README.md} ${name}/README.md \
      --replace-fail @version@ ${lambda-engine.version} \
      --replace-fail @glibc@ "''${glibc#GLIBC_}" \
      --replace-fail @libraries@ "$libraries"
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -czf $out ${name}
  ''
