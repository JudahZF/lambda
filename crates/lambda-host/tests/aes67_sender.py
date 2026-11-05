#!/usr/bin/env python3
"""A software AES67 sender for the Lambda AES67 test, on GStreamer.

The same as qubit-io's tests/aes67_sender.py. gst-launch cannot choose the
pipeline base time, so the RTP timestamps of its payloaders have a random
offset. This script runs the pipeline with the monotonic system clock and
base time 0: the running time is then the monotonic clock. The test gives:

- --start-ns: the monotonic time of the first sample. The test picks the
  monotonic time of a Lambda media time, so the stream is on the PTP
  timeline of Lambda (the locked clock mode).
- --rtp-offset: the payloader timestamp offset that makes the first RTP
  timestamp the media time of the first sample plus the stream's
  a=mediaclk:direct offset.

The audio is white noise: the test captures the packets and compares the
samples that Lambda sends back with them.
"""

import argparse
import sys

import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gst  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--group", required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--interface", required=True, help="interface name")
    parser.add_argument("--source", required=True, help="source IPv4 address")
    parser.add_argument("--channels", type=int, required=True)
    parser.add_argument("--rate", type=int, required=True)
    parser.add_argument("--frames", type=int, required=True, help="frames per packet")
    parser.add_argument("--payload-type", type=int, required=True)
    parser.add_argument("--start-ns", type=int, required=True)
    parser.add_argument("--rtp-offset", type=int, required=True)
    parser.add_argument("--seconds", type=float, required=True)
    args = parser.parse_args()

    Gst.init(None)
    ptime_ns = args.frames * 1_000_000_000 // args.rate
    pipeline = Gst.parse_launch(
        f"audiotestsrc is-live=true wave=white-noise volume=0.5 "
        f"samplesperbuffer={args.frames} timestamp-offset={args.start_ns} "
        f"! audio/x-raw,rate={args.rate},channels={args.channels} "
        f"! audioconvert dithering=none noise-shaping=none "
        f"! audio/x-raw,format=S24BE,layout=interleaved "
        f"! rtpL24pay pt={args.payload_type} timestamp-offset={args.rtp_offset} "
        f"min-ptime={ptime_ns} max-ptime={ptime_ns} "
        f"! udpsink host={args.group} port={args.port} multicast-iface={args.interface} "
        f"bind-address={args.source} ttl-mc=1 auto-multicast=true sync=false async=false"
    )
    pipeline.use_clock(Gst.SystemClock.obtain())
    pipeline.set_start_time(Gst.CLOCK_TIME_NONE)
    pipeline.set_base_time(0)
    pipeline.set_state(Gst.State.PLAYING)
    message = pipeline.get_bus().timed_pop_filtered(
        int(args.seconds * Gst.SECOND), Gst.MessageType.ERROR | Gst.MessageType.EOS
    )
    pipeline.set_state(Gst.State.NULL)
    if message and message.type == Gst.MessageType.ERROR:
        error, debug = message.parse_error()
        print(f"aes67_sender: {error.message} ({debug})", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
