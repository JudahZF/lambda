# Phonon preamp control: Lambda's draft

**Status: DRAFT, 14 November 2026.** This is Lambda's draft of what it
needs from a Phonon stage box to control its preamps. It is not a
specification. Phonon's repository will own the real message schema (its
CDDL); Tunnel owns the product channel and its namespace registry. Neither
has accepted the Tunnel and Phonon change proposal of 20 October 2026
(`tunnel/plans/2026-10-20-tunnel-phonon-change-proposal.html`, change 2),
on which this draft builds. When Phonon writes its schema, Lambda's code
follows it and this file goes.

The code: `crates/lambda-host/src/preamp/phonon_draft.rs` (the backend,
`PhononDraft`) and `phonon_draft/messages.rs` (the draft's Rust types and
their CBOR encoding). Architecture section 8.10 describes how the host
uses it, and gain compensation (plan package F2).

## Turn it on

Only for development. The host starts the backend when both are true:

- `lambda-engine serve --phonon-draft on` (`HostConfig::phonon_draft`).
  The default is off; the option is not saved; it is ignored with
  `--fake-preamps`.
- The show runs on the Tunnel clock, and the Tunnel device is adopted.

## Transport

- Tunnel product channel (`tunnel/spec/07-product-channel.md`),
  namespace **6** (`phonon`), as the proposal asks. The registry in 07
  section 10.1 does not list it yet. The pinned Tunnel (revision 4ee4078)
  accepts it: a product port refuses only namespace 0, so the tests use the
  real simulated product channel of `tunnel-device`, not a fake.
- Lane 0, one lane in each direction between the controller's
  "Lambda inputs" endpoint and the Phonon's source endpoint.
- Each message is one CBOR array `[type, body]`. A gain is an integer in
  tenths of a dB, as in the proposal's `gain-step` sketch.

## Messages (CDDL)

```cddl
; Controller to Phonon
to-phonon = [0, subscribe] / [1, set]

subscribe = {
  0 => [* input],          ; the inputs that the sender claims as gain owner
  1 => bool,               ; full: send a state report of every input
  2 => bstr .size 16,      ; owner: the controller identity of the sender
}

set = {
  0 => input,
  1 => setting,
}

setting = [0, tenths]      ; gain
        / [1, bool]        ; pad
        / [2, bool]        ; phantom power
        / [3, ? uint]      ; high-pass, Hz; absent: off

; Phonon to controller
from-phonon = [0, hello] / [1, state] / [2, gain-step]

hello = {
  0 => uint,               ; boot: a random number for each boot
  1 => uint,               ; the input count
}

state = {
  0 => input,
  1 => tenths,             ; gain
  2 => bool,               ; pad
  3 => bool,               ; phantom power, after its ramp
  ? 4 => uint,             ; high-pass, Hz; absent: off
  ? 5 => bstr .size 16,    ; the controller identity of the input's gain owner
}

; The proposal's sketch, with key 4 added.
gain-step = {
  0 => input,
  1 => tenths,             ; old gain
  2 => tenths,             ; new gain
  3 => media-time,         ; the first sample at the new gain (TIME-38)
  4 => bool,               ; restore: the first gain set since boot
}

input  = 0..15
tenths = int
```

## Behaviour that Lambda assumes

- Phonon stores nothing and boots at phantom off, pad on, minimum gain
  (Phonon spec, section 07).
- A controller subscribes after the Phonon joins and again about once a
  second. Phonon answers each subscribe with `hello`. To a new subscriber,
  and when `full` is true, it also sends a `state` of every input. Lambda
  sets `full` while it lacks the state of an input.
- **Controller identity.** Each subscribe names the identity under which
  the sender claims and sets (`owner`, key 2). A standalone Lambda sends
  the endpoint ID of its "Lambda inputs". Both engines of a protected pair
  send one identity: the 14 bytes `lambda-pair-id` and the protected group
  number, big-endian (`owner_identity`). The group number is unique in one
  Tunnel system and both engines have it. So the pair is one owner: the
  engine in control may set an input that the pair claimed, also right
  after a takeover, with no new claim and no release.
- The first identity that claims an input is its gain owner. Only a
  subscriber of the owner's identity may `set` the input. Both engines of
  a pair claim, so the claim stays when one of them is gone.
- **A state report once the value is in effect.** Phonon answers a `set`
  with a `state` of the input once the value is in effect: a gain at or
  after the media time of its step, the pad and the high-pass at once,
  phantom power after its ramp. A refused or clamped value is reported at
  once. Lambda counts a value as pushed only on that report, and sends the
  change that lowers the level first, the one that raises it only after
  that report (pad in before gain up, gain down before pad out). A report
  that came before the step would let the pad come out while the old,
  higher gain is still on.
- A lost `set` gets no report; Lambda sends it again after 1 s, 2 s, 4 s,
  then every 8 s. Setting a value that the input has already is harmless.
- A new `boot` number tells the controller that the Phonon booted: it is
  at its boot state and has forgotten every subscriber and owner. Lambda
  passes the boot number with each state report; a new one clears the
  compensation of the Phonon's inputs and makes the owner push again. A
  lost subscription (path A failed) is no reboot: the inputs read offline,
  and the compensation stays, as the Phonon kept its gain.
- After a reboot, the owner pushes gain, pad and high-pass, and phantom
  power only where it had confirmed phantom on before the reboot.
  Phantom power never changes for a show load or an ownership change.
- Phonon applies a gain change at a media time m that it picks a lead time
  ahead, and sends a `gain-step` to every other subscriber when it
  schedules the step, not after it. It sets the analogue step early by the
  ADC's delay, so that the first converted sample at the new gain has
  media time m.
- A non-owner Lambda applies the opposite digital gain from the engine
  input frame of m: the sample reaches "Lambda inputs" at presentation
  time m + L, where L is the declared latency of its flow.
- `restore` is true for the first gain set of an input since boot: the
  owner's push. A non-owner does not compensate it; the gain after it is
  its new reference. Without the flag, a non-owner would compensate the
  push and keep the boot level after every power cycle.
- Every message from a Phonon is checked: one that does not decode, names
  an input at or above the input count, holds a gain outside 5.6 to
  68.6 dB (56 to 686 tenths) or a high-pass outside 20 to 400 Hz, or a
  `hello` with more than 64 inputs, is dropped and counted (host report
  key 30, `rejected`).

## What is open

These are for Phonon and Tunnel to decide. Lambda's draft takes the
simplest choice that its tests need.

1. **How an owner is claimed and enforced.** The draft's rule (the first
   identity that claims wins, the owner stays) has no release and no
   protection against a controller that claims by mistake. Decision 11 of
   the plan makes a main and a backup engine one owner; the draft does it
   with one controller identity for both (above). **Requirement:** Phonon
   must authorize a `set` by the identity that its sender's subscribe
   named, not by the sender's endpoint, so that the engine in control of a
   pair can set after a takeover with no new claim. How Phonon trusts an
   identity is open.
2. **How late a `gain-step` may arrive.** The product channel gives no
   delivery deadline: a lost datagram is sent again after 50 ms or more,
   and a lane gives up 3 150 ms after its last progress (07 sections 6.2
   and 7.7). A report that comes after Lambda processed sample m is
   applied at once and counted (host report key 30); the mix level moves
   for that time. The lead time that Phonon picks sets how often that
   happens; it is a Phonon and Lambda decision.
3. **Path A only.** The product channel runs on path A only (PROD-01), so
   preamp control and gain-step reports stop when path A fails, while
   audio continues on path B. Lambda then reads the Phonon as offline and
   keeps the compensation that it had (the gain did not change), but sees
   no new step: a step by another controller during the outage is not
   compensated until it is cleared.
6. **Route changes have no media time.** Lambda reads the routes into
   "Lambda inputs" every 250 ms and clears an input's compensation in the
   pass that sees its new source. Between the change and that pass, up to
   250 ms plus one registry query, the new source gets the old source's
   compensation (at most the Phonon's gain span, 63 dB). **Requirement for
   Tunnel:** a route-change notice to the controller of the sink, with the
   media time of the first sample of the new source, so that Lambda can
   clear the offset at that exact frame, as it applies a gain step.
4. **Endpoint identity after a power cycle.** Lambda names a preamp by
   (endpoint ID, input). The draft assumes that a Phonon keeps its
   endpoint ID across a power cycle, although it stores nothing, and
   detects the reboot by the `boot` number. If the ID changes, the show's
   preamps would read offline.
5. **The additions to the proposal's sketch:** `restore` in `gain-step`,
   `boot` in `hello`, `full` and `owner` in `subscribe`, and a `state`
   report once a value is in effect. Each came from the simulated Phonon
   in Lambda's tests or from the review of 14 November.

## Tests

`crates/lambda-host/tests/phonon_draft_sim.rs` runs two Lambda devices and
a simulated Phonon on `tunnel-device`'s simulated system. The simulated
Phonon applies a gain at its media time and reports it then, the pad at
once; a test can make it lose every set or send malformed messages. The
tests: a joined Phonon gets the owner's gain, pad and high-pass, never
phantom power; an operator's phantom action switches it, last; a recall
from 59.6 dB with the pad in to 39.6 dB with the pad out sends the gain
first and the pad only after the Phonon's report, so the level never
rises; a lost set goes again until the Phonon confirms it; malformed
messages are dropped and counted; the other engine sends nothing and
reads the state; a gain step by the owner reaches the other engine as a
compensation record at the frame of its media time plus the flow latency;
the two engines of a protected pair are one owner: the one that follows
compensates nothing, and after a takeover the other pushes with no new
claim; a route change moves the preamp to the engine input that it feeds
now; a Phonon that leaves reads offline, and when it comes back the owner
pushes again. No test ran against Phonon firmware: none exists.
