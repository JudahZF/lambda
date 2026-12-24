# The Lambda appliance in a VM: the service starts and reports ready, serves the web client,
# `lambda-engine pair` gets a code over the local socket, another user is refused, and systemd
# restarts the engine when its keep-alives stop. JACK uses the dummy driver; the VM has no audio
# device.
{ module }:
{
  name = "lambda-appliance";

  nodes.machine =
    { pkgs, ... }:
    {
      imports = [ module ];
      environment.systemPackages = [
        pkgs.jack-example-tools
        pkgs.curl
      ];
      services.lambda-engine = {
        enable = true;
        jack.driver = "dummy";
        watchdogSec = 4;
        # QEMU's watchdog device stands in for the AMD chipset watchdog.
        hardwareWatchdog.module = "i6300esb";
      };
      virtualisation.qemu.options = [ "-device i6300esb" ];
      virtualisation.memorySize = 2048;
      virtualisation.cores = 4;
      # The data directory on its own disk, with room for the Wine prefix that
      # the first start makes (about 250 MB).
      virtualisation.emptyDiskImages = [ 2048 ];
      virtualisation.fileSystems."/var/lib/lambda" = {
        device = "/dev/vdb";
        fsType = "ext4";
        autoFormat = true;
      };
      users.users.alice.isNormalUser = true;
    };

  testScript = ''
    import re

    machine.wait_for_unit("multi-user.target")

    with subtest("the system settings apply"):
        cmdline = machine.succeed("cat /proc/cmdline")
        assert "preempt=full" in cmdline and "threadirqs" in cmdline, cmdline
        machine.succeed("lsmod | grep -q '^ntsync'")
        machine.succeed("findmnt -n -o SOURCE /var/lib/lambda | grep -q /dev/vdb")
        machine.succeed("test \"$(stat -c '%U %a' /var/lib/lambda)\" = 'lambda 700'")
        machine.succeed("systemctl show -p LimitRTPRIO --value lambda-engine | grep -qx 95")
        machine.wait_for_open_port(22)

    with subtest("systemd drives the hardware watchdog"):
        machine.succeed("test -c /dev/watchdog0")
        machine.succeed("systemctl show -p RuntimeWatchdogUSec --value | grep -qx 30s")

    with subtest("the service reports ready on JACK at 32 frames"):
        machine.wait_for_unit("lambda-engine.service")
        machine.succeed("systemctl show -p StatusText --value lambda-engine | grep -q 'Listening on port 5190'")
        machine.wait_for_open_port(5190)
        jack = "runuser -u lambda -- env JACK_PROMISCUOUS_SERVER=jackaudio"
        out = machine.succeed(f"{jack} jack_bufsize")
        assert re.search(r"\b32\b", out), out
        machine.wait_until_succeeds(f"{jack} jack_lsp | grep -q '^quanta_audio:'", timeout=60)

    with subtest("the control port serves the web client"):
        page = machine.succeed("curl -sk https://localhost:5190/")
        assert '<div id="root">' in page, page
        m = re.search(r'src="(/assets/[^"]+\.js)"', page)
        assert m is not None, page
        kind = machine.succeed(
            f"curl -sk -o /dev/null -w '%{{content_type}}' https://localhost:5190{m.group(1)}"
        )
        assert kind.split(";")[0] in ("text/javascript", "application/javascript"), kind

    with subtest("pair prints a code over the local socket"):
        machine.succeed("test \"$(stat -c '%U %a' /var/lib/lambda/local.sock)\" = 'lambda 600'")
        for user in ["root", "lambda"]:
            out = machine.succeed(f"runuser -u {user} -- lambda-engine pair")
            assert re.search(r"Pairing code [0-9]{6} \(valid for [0-9]+ seconds\)", out), out
        assert re.search(r"code [0-9]{6}", machine.succeed("journalctl -u lambda-engine")) is None

    with subtest("another user is refused"):
        out = machine.fail("runuser -u alice -- lambda-engine pair 2>&1")
        assert "only the engine's user or root" in out, out
        # With the file modes open, the peer credential check still refuses.
        machine.succeed("chmod 0711 /var/lib/lambda && chmod 0666 /var/lib/lambda/local.sock")
        out = machine.fail("runuser -u alice -- lambda-engine pair 2>&1")
        assert "only the engine's user or root" in out, out
        machine.succeed("chmod 0600 /var/lib/lambda/local.sock && chmod 0700 /var/lib/lambda")

    with subtest("systemd restarts the engine when the keep-alives stop"):
        pid = machine.succeed("systemctl show -p MainPID --value lambda-engine").strip()
        machine.succeed(f"kill -STOP {pid}")
        machine.wait_until_succeeds("journalctl -u lambda-engine | grep -q 'Watchdog timeout'", timeout=60)
        machine.wait_until_succeeds(
            "test \"$(systemctl show -p NRestarts --value lambda-engine)\" -ge 1"
            f" && test \"$(systemctl show -p MainPID --value lambda-engine)\" != {pid}"
            " && systemctl is-active lambda-engine",
            timeout=120,
        )
        machine.succeed("runuser -u root -- lambda-engine pair")
  '';
}
