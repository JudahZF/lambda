# The D: image of the Windows plug-in VM (plan section 07): a read-only ISO that each Lambda
# release builds. It holds the agent, the worker and the scanner, the IVSHMEM and virtio-serial
# drivers, and the guest scripts. Nix never contains Windows itself.
#
# `passthru.imageId` is the ID that the agent reports from `\lambda\image-id.txt`. The module
# gives the same ID to the engine, which compares them (the update check of section 07).
{
  lib,
  runCommand,
  fetchurl,
  xorriso,
  unzip,
  openssl,
  virtio-win,
  pluginHelpers,
}:
let
  # The IVSHMEM driver: virtio-win upstream build 0.1-161, the newest build that ships it.
  ivshmem = fetchurl {
    url = "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/upstream-virtio/virtio-win10-prewhql-0.1-161.zip";
    hash = "sha256-6Z8VMgtWF8ZHhHdu9IAySO7+FgfW5jaUjfYY3umQndg=";
  };
  guest = ./lambda-vm/guest;
  imageId = builtins.substring 0 32 (
    builtins.hashString "sha256" (
      lib.concatStringsSep " " [
        "${pluginHelpers}"
        "${ivshmem}"
        "${virtio-win}"
        "${guest}"
      ]
    )
  );
in
runCommand "lambda-vm-image.iso"
  {
    nativeBuildInputs = [
      xorriso
      unzip
      openssl
    ];
    passthru = { inherit imageId; };
  }
  ''
    root=$PWD/root/lambda
    mkdir -p $root/drivers/ivshmem $root/drivers/vioserial
    unzip -q -j ${ivshmem} 'Win10/amd64/ivshmem.inf' 'Win10/amd64/ivshmem.sys' \
      'Win10/amd64/ivshmem.cat' -d $root/drivers/ivshmem
    # The catalogue's Red Hat signing certificate, for the guest's TrustedPublisher store.
    openssl pkcs7 -inform DER -in $root/drivers/ivshmem/ivshmem.cat -print_certs |
      awk '/^subject=.*O=Red Hat/ {take=1} take {print} /END CERTIFICATE/ {if (take) exit}' |
      openssl x509 -outform DER -out $root/drivers/redhat.cer
    cp ${virtio-win}/vioserial/w11/amd64/vioser.{inf,sys,cat} $root/drivers/vioserial/
    cp ${pluginHelpers}/libexec/lambda/windows/{sp-vm-agent,sp-plugin-worker,sp-plugin-scanner}.exe $root/
    for script in ${guest}/*.cmd; do
      sed 's/$/\r/' $script > $root/$(basename $script)
    done
    echo ${imageId} > $root/image-id.txt
    xorriso -as mkisofs -quiet -o $out -V LAMBDA_D -J -R root
  ''
