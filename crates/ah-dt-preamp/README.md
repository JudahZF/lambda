# ah-dt-preamp

Provenance: **disasm**, and **capture** for `dt` and `conmon`. Recovered by disassembling stock
firmware and A&H's DT Preamp Control app. A capture of that app and a DT168 (V1.4) on
29 November 2026 confirms the `dt` bodies (get all, version, set and its echo) byte for byte
and gives the ConMon packet (`conmon`). The `card` path is still untested.

Copied from the `allen-heath` research repository (`protocols/crates/ah-dt-preamp`, commit
`7e8c149`), where the long-form notes below also live. Lambda's driver for it is
`tools/ah-dt-driver`.

Control of the preamps (gain, −20 dB pad, +48 V) of Allen & Heath's DT expanders (DT168,
DT164-W). Two paths reach a DT, and the crate has a codec for each:

- **`dt`: direct, over the Dante network.** A&H ConMon vendor messages sent to the DT by its
  Dante device name. This is what DT Preamp Control does.
- **`card`, `message`, `driver`: from a dLive MixRack or an Avantis**, through the FPGA of its
  Port B Plus Dante card. `driver` models the stock order of commands as a sans-IO state
  machine.

`preamp` holds what both share. Plain codecs, no I/O.

Evidence tags: **P** = DT Preamp Control V1.21 (`DT Preamp Control.exe`, x86-64, Qt5 + Audinate
DAPI), **D** = DT controller firmware V1.4 carried inside P (`DT Box 1604` and `DT Box 1608`
apps, Cortex-M at `0x08010000`; both builds checked), **M** = dLive MixRack V2.12 `TLDStageBox`
(ARM), **A** = Avantis V2.02 `Console` (x86-64), **S** = dLive Surface V2.12 (names only).
**proven** = read in the code at the named address, **inferred**, **unknown**. Long-form notes
(not tracked): `firmware/dt/re/notes/dt-control.md` (P, D) and
`firmware/dt/re/notes/dante-preamp.md` (M, A).

## Shared: gain and flags (`preamp`)

| Fact | Tag | Evidence |
|---|---|---|
| Gain is a 16-bit word, 1/256 dB, offset-binary (`0x8000` = 0 dB) | proven | D `FUN_08010ed4`: `x ^ 0x8000`, clamp, high byte indexes a 0..=60 dB table |
| A DT applies whole dB only (the low byte is dropped) | proven | D `FUN_08010ed4` stores `x & 0xff00` |
| P offers +5 to +60 dB (`0x8500..=0xbc00`) | proven | P `cDTPreampGainAdaptingDriver` ctor `FUN_14000b5b0` |
| `0x8500` is also M's Dante-card reset value | proven | M `FUN_002e5670` |
| A DT channel with no saved state starts at +28 dB (`0x9c00`), flags off | proven | D `FUN_080112b4` |
| Flags bit 0 = pad, bit 1 = +48 V | proven | P `FUN_1400100d0` builds `pad + 2 * 48v`; P reply parser `FUN_14000bf60` reads `bit 0` → pad, `bit 1` → 48 V |
| A pad change mutes the DT channel for 100 ms, a 48 V change for 2 s | proven | D `FUN_08010af0`, delays `100000` / `2000000` at `0x08010bf4` / `0x08010bfc` |
| With the pad on, the input is 20 dB lower | proven (app text) | P help PDF; QML `conversionOffset: driverForPad.value ? -20 : 0` |

## Direct: DT over Dante (`dt`)

### Transport

| Fact | Tag | Evidence |
|---|---|---|
| P sends each body with Audinate's `conmon_client_send_control_message`, target = Dante device name, vendor ID `"AllenHth"` (8 bytes), and the argument `0xffff` | proven (call), unknown (meaning of `0xffff`) | P `FUN_14000d780` → `FUN_1400301e0` (string "conmon_client_send_control_message"); vendor ID at `0x1405c4010` |
| P takes replies from ConMon messages whose vendor ID is `"AllenHth"` and dispatches on body byte 1 | proven | P `FUN_14000d210` → `FUN_14000fcb0` |
| P queues requests, drops a queued set when a newer one for the same channel follows, and retries up to 32 times | proven | P `FUN_140012410`, `FUN_14000d4d0` ("Too many retries!") |
| On the DT, the Brooklyn-II passes the body to the controller over SPI as an Audinate host-interface packet of type 2 (`"DNTE"` frame, COBS) | proven | D `FUN_08012430`, `FUN_08012218`, `FUN_08012ae0`; strings "Brooklyn-II SPI slave packet", "COBS decode error" |
| The ConMon packet: 24-byte header (`ff ff`, length BE16, sequence BE16, `00 00`, sender MAC, `00 00`, `"AllenHth"`), then the body. Requests to UDP 8700; replies to the controller's UDP 8702 and to 224.0.0.231:8702. No handshake; the DT's reply sequence is its own counter | capture | `conmon`; vectors in `tests/dt.rs` |
| The app sends fractional gain words while a control moves, and the DT echoes them unchanged | capture | sets of `0x9ba4`, `0x9b03`, … |

### Body

`[form, command, 00, 00, data…]`. Form 1 = gain word + flags; form 0 = one raw byte per
channel. P sends form 1 for every preamp request.

| Command | Direction | Data | Tag | Evidence |
|---|---|---|---|---|
| 1 set | to DT | channel, gain LE16, flags; P sends 16 bytes (8 trailing zeros) | proven | P `FUN_1400100d0`; D case 1 → `FUN_08010fdc` |
| 1 | from DT | echo of the set body | proven | D case 1 replies with the received body; P case 1 |
| 2 get one | both | request: channel at data 0; reply as set | proven (D, P parse), no sender in P | D case 2, P case 2 |
| 3 get all | both | request 4 bytes; reply 52 bytes: 16 × (gain LE16, flags) | proven | P `FUN_14000fc70`; D case 3 (`0x34` bytes); P case 3 |
| 4 version | both | request form 0, 4 bytes; reply data: major, minor, board ID | proven | P `FUN_14000fc90`; D case 4 writes `0x0401` (V1.4) and the board ID read at start-up ("BoardID: %02X") |
| 5..8 firmware update | both | CRCs, data blocks for `DT_Main.bin` / `DT_FPGA.bin`, commit | proven (exists), not decoded | D cases 5–8; P `FUN_14000f670` (`Upd1604/…`, `Upd1608/…`) |
| channels | | 16 per DT (`0..16`) | proven | D 16 records of `0x24` bytes; case 3 loops 16; P loops 16 |
| form 0 | | raw byte per channel, written straight to the preamp control registers | proven (D `FUN_08011044`), not decoded | |

Channel names are not part of this protocol: P's help says names change via Dante Controller.

## From a mixer: Port B Plus Dante card (`card`, `message`, `driver`)

### Host-to-FPGA commands (`card`)

Same 10-byte framing as `ah_snake::fpga` (length, `02`, length − 10, port, endpoint, `00`).
M and A write identical bytes. Replies have no 4-byte prefix.

| Command | Endpoint | Payload | Reply | Tag | Evidence |
|---|---|---|---|---|---|
| `SetProgReg(v)` | `0x15` | `v` | none | proven | `SetupProgReg` M `002e191c`, A `004a7020` |
| `ReadStatus(v)` | `0x14` | `00 v`, v = last prog reg written | 2 bytes | proven | `ReadInternalNetworkBridgeSwitchAndDataAvailable` M `002e19c8`, A `004a70c0` |
| `ReadWord` | `0x14` | `00 00 00 00` | 4 bytes: next word of a module message | proven | `DanteSPITransaction` M `002e1a70`, A `004a7160` |
| `Send(SetMicPre)` | `0x15` | 16-byte message | none | proven | `SendMicPre` M `002e1c08` (listing), A `004a72b0` |
| `Send(GetChannelStatus)` | `0x15` | 12-byte message | none | proven; no caller found in M or A | `GetDanteChannelStatus` M `002e1b20`, A `004a7200` |
| prog reg values | | only `0x19` and `0x99` | | proven (use), unknown (bits) | M `002e1d38`, A `004a73a0` |
| status byte 1 bit 5 / bit 6 | data available / "internal network bridge switch" | | | proven (use) | M `002e9160`, A `004baab0`, M `FUN_000ad570` |
| port byte | `SetProgReg`, `ReadStatus` use the constructor's second argument (M `0x18`, A `0x24`), the others the `cUSBManager` index (M `0x0d`, A `0x19`) | | | proven (fields), unknown (relation) | functions above |

### Module messages (`message`)

`"DNTE"`, length (BE16), `00 01`, body `[00, command, 00, 00, data…]`.

| Fact | Tag | Evidence |
|---|---|---|
| `"DNTE"` + BE16 length is the Dante module's SPI packet framing, not an A&H tag | proven | D reads Brooklyn-II SPI packets with the same magic and length (`FUN_08012218`) |
| The mixer writes `00 01` and a plain body; the DT side has `00 00` and a COBS payload | proven (bytes), inferred (that `00 01` selects another packet type) | M `SendMicPre`; D `FUN_08012a98` |
| 0 Set Mic Pre (host → module): channel, gain **LE16**, flags | proven | `SendMicPre`; A logs "Set Micpre Rx'd!" if a module sends 0 |
| 1 Mic pre state (module → host): channel, gain **BE16**, flags | proven | M `002e5a2c`, A `004a7a20` |
| 2 Channel status: host no data; module 16 bytes, bit per channel → Port B input socket type 2 or 0 | proven (use), inferred ("has a remote preamp") | M `002e5ef4`, A `004a8320` |
| 3 Version: major, minor → `"UF V%d.%d"` on AHNet `0x1000` | proven | M `002e598c`, A `004a7990` |
| data at body offset 4 | proven | A global `0x02ad1a31` = 4 |
| receiver: skip to `"DNTE"`, length word, body, rest of the last word dropped | proven | M `002e904c`, A `004ba930` |
| The set data (channel, gain LE, flags) equals the DT's set data, so the module most likely relays it to the DT | inferred | compare M `SendMicPre` and P `FUN_1400100d0` |
| The mixer's command numbers differ from the DT's (0 vs 1 for set) | proven | tables above |

The stock host bounds neither the body length nor the channel byte. `Reply::decode` rejects
both.

### Scheduling (`driver`)

`Driver` follows the send service (M `002e1d38`, A `004a73a0`) and the reply service
(M `002e9160`, A `004baab0`), proven:

1. The first command is `SetProgReg(0x99)`; a pending close always goes first.
2. While the module has data: `SetProgReg(0x19)` if not open, then `ReadWord` and `ReadStatus`
   in turn. A status without the data bit closes the burst.
3. Otherwise, once per tick: `SetProgReg(0x19)` if not open, then up to 8 `SetMicPre`
   (lowest dirty channel first). When none is left: close next, and end the tick with
   `ReadStatus`.

What sets the tick flag (M `+0x0c`, A `+0x18`) was not traced (**unknown**).

## Where the logic lives (no FPGA tables)

| Fact | Tag | Evidence |
|---|---|---|
| Mixer card FPGA images: the xc6slx16 designs have no block RAM data; the LFE5U-45F designs one block of 2048 9-bit words, 118 non-zero, high-entropy, no `DNTE`, no `0x19` / `0x99` | proven | `tools/re/fpga` decode, streams `fee180595998`, `08ab3bc2f325`, `1492e20f4978`, `6056649965b9` |
| The DT's FPGA is a Spartan-6 XC6SLX4 (IDCODE `0x04000093`), loaded by the controller ("FPGA_Program", "FPGA CRC"); preamp control is done in the controller's software | proven | P Qt resources: two zlib bitstreams next to each controller app; D strings |
| In P, both images ship as Qt resources: bootloader + factory FPGA HEX files, `"1.4"`, then per board an FPGA bitstream, a 16-byte `"AHDT"` header and the raw app | proven | resource chain walked from file offset `0x425230` |

## Not covered

- **Dante discovery.** `conmon` needs the DT's IP address; finding it by Dante device name
  (mDNS `_netaudio-cmc._udp`) is not done.
- **DT firmware update** (commands 5–8) and the form-0 raw register writes. Both can leave a
  unit in a bad state; they are documented, not encoded.
- **Qu-5, SQ-5, SQ-5+.** Their Dante card messages use `[form, command, 0, 0, …]` like the DT
  body, but were not decoded.
- **The module relay** between a mixer's card and a DT: in the Dante module's firmware, which
  no image here contains.
- **Card variant codes**, the tick period, and the prog reg bits (see the notes).
