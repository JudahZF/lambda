# Licensing and Commercial License

Lambda is copyright (c) 2026 **Judah Fuller**, operating under the brand name **Quanta Systems** (a project and brand name, not a registered corporate entity).

This repository uses two license tiers:

1. **Core product — Dual-licensed (GNU AGPLv3 or Commercial License).** The audio engine, DSP, host runtime, operator UIs, and NixOS appliance modules are available under the [GNU Affero General Public License v3.0](LICENSE) or a separate commercial license from Judah Fuller.
2. **Ecosystem, SDK, and specifications — MIT License.** The FX catalogue, show model, control protocol, client library, preamp driver SDK, protocol specifications, and preamp drivers are licensed under the [MIT License](LICENSE-MIT) so third-party tools, remote clients, and hardware drivers can integrate with Lambda without copyleft obligations.

## License map

| Path | Role | License |
| --- | --- | --- |
| `crates/lambda-dsp` | DSP kernels (FX and parameter descriptors live in the MIT-licensed `lambda-catalogue`) | AGPLv3 or Commercial |
| `crates/lambda-engine` | Real-time and offline mixing engine | AGPLv3 or Commercial |
| `crates/lambda-host` | Host runtime, networking, MIDI, plug-in hosting | AGPLv3 or Commercial |
| `apps/lambda` | Desktop application | AGPLv3 or Commercial |
| `apps/lambda-engine` | Headless engine binary (`lambda-engine`) | AGPLv3 or Commercial |
| `web/` | Browser operator UI | AGPLv3 or Commercial |
| `nix/`, `flake.nix` | NixOS appliance module, packages, and tarball | AGPLv3 or Commercial |
| `crates/lambda-catalogue` | FX kinds, parameter descriptors, sample rate and format types | MIT |
| `crates/lambda-model` | Show data model | MIT |
| `crates/lambda-protocol` | Control protocol types and CBOR codecs | MIT |
| `crates/lambda-client` | Remote client library | MIT |
| `crates/lambda-preamp-driver` | Preamp driver protocol and SDK | MIT |
| `crates/ah-dt-preamp` | Allen & Heath DT preamp codecs | MIT |
| `spec/` | CDDL schemas, DSP specs, and test vectors | MIT |
| `tools/preamp-driver-example` | Example preamp driver | MIT |
| `tools/ah-dt-driver` | Allen & Heath DT preamp driver | MIT |
| Everything else in this repository | Tools, tests, build scripts, and supporting files | AGPLv3 or Commercial |

Each crate's `Cargo.toml` is the authoritative record for that crate. The companion dependencies `quanta-audio-io`, `quanta-aes67`, `superposition`, and `tunnel` live in separate repositories and are licensed under MIT / Apache-2.0.

## When you do not need a commercial license

You can use the AGPLv3-licensed parts of Lambda free of charge under the terms of [LICENSE](LICENSE) if you comply with its conditions — in particular, if you distribute Lambda or run a modified version that users interact with over a network (including the built-in web UI or control protocol), you must make the complete corresponding source code available under AGPLv3.

You never need a commercial license to use the MIT-licensed crates or specifications in open-source or proprietary software, as long as you keep the copyright and permission notice in [LICENSE-MIT](LICENSE-MIT). That includes building proprietary remote controllers, show-file tools, or preamp drivers against `lambda-catalogue`, `lambda-model`, `lambda-protocol`, `lambda-client`, `lambda-preamp-driver`, `ah-dt-preamp`, or `spec/`.

## When you need a commercial license

A commercial license from Judah Fuller is required if you want to use the AGPLv3-licensed parts of Lambda without the obligations of the AGPLv3, including when you:

- Embed Lambda's engine, host, UI, or appliance modules in closed-source software, hardware, or dedicated appliances.
- Distribute modified versions of Lambda without releasing your modifications under the AGPLv3.
- Offer a hosted or networked service running a modified version of Lambda without providing the corresponding source code to users.
- Integrate Lambda into an OEM product, console, or commercial installation that requires proprietary extensions or indemnification.
- Want commercial support, custom engineering, or turnkey appliance agreements.

## Commercial licensing inquiries

To discuss a commercial license, OEM integration, or support agreement, contact Judah Fuller at **licensing@quanta.audio** (or via GitHub).

Please include a brief description of your product or deployment, which parts of Lambda you plan to use, and your timeline.
