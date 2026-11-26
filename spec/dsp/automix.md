# Automatic microphone mixer (automix)

Status: **reference contract**, 25 November 2026; the NOM mode, the chair
and the monitor rule 26 November 2026. Implementation:
`crates/lambda-dsp/src/automix.rs` (the kernel) and the engine compiler
`crates/lambda-engine/src/plan` (where it acts and how a group runs). It has
no FX wire code: it is a stage of the channel strip, not an insert. Vectors:
`spec/vectors/automix.cbor` (kind code 258).

## Purpose

An automatic microphone mixer for speech, in two modes, a choice of each
group (as the "D-Classic" and "NOM" modes of an Avantis):

- **Gain sharing** (the Dugan principle, the default). Each member's gain is
  its own level divided by the sum of the levels of the group's members, so
  the gains of a group add up to 1: the group always has the gain of one
  open microphone. A member that talks takes the gain; the others are
  turned down by as much as the talker is louder than they are. Two
  members that talk at the same level each get −6 dB. When nobody talks,
  the members share the gain equally, by weight.
- **NOM** (number of open microphones). Each member has a gate. A gate
  opens when the member is near the loudest member of the group and clear
  of its own noise floor, holds for 0.5 s after that, and when closed turns
  the member down by a fixed 15 dB. The group turns every member down by a
  set amount (3 dB by default) for each doubling of the open microphones,
  so the sum of the open microphones keeps the level of one. The last
  microphone that opened stays open when every other gate closes, so the
  room never goes dead. A chair member, while its gate is open, closes the
  gates of the other members.

A show holds at most 4 groups (`MAX_AUTOMIX_GROUPS`) of at most 64 members
each (`MAX_AUTOMIX_MEMBERS`). A member is a channel, mono or stereo; a
channel is in at most one group.

## Parameters

The automix is not an FX kind, so it has no `PARAMS` table. The show model
holds these values (`spec/protocol.cddl`, `automix-group`). Parameters
(scenes store them, none needs a new plan):

| Value | Where | Range | Default | Smoothing |
| --- | --- | --- | --- | --- |
| On | group (`AutomixGroupParam::On`) | off, on | on | the 5 ms participation ramp of every member |
| Threshold | group (`AutomixGroupParam::Threshold`), NOM | −20 to 0 dB | −6 dB | none: it moves the gate decisions, the gate ramps smooth them |
| NOM step | group (`AutomixGroupParam::NomStep`), NOM | 0 to 6 dB | 3 dB | the 20 ms slew of the NOM gain |
| Weight | member (`AutomixMemberParam::Weight`) | −12 to +12 dB | 0 dB | 20 ms, linear gain (`Smoother`, `PARAM_RAMP_MS`) |
| Bypass | member (`AutomixMemberParam::Bypass`) | off, on | off | the 5 ms participation ramp of the member |
| Chair | member (`AutomixMemberParam::Chair`), NOM | off, on | off | the gate ramps |

Setup (structure, an edit and a new plan, `Edit::SetAutomixSetup`; the
members' strips fade for the change, see [Engine placement](#engine-placement)):

| Value | Choices | Default |
| --- | --- | --- |
| Mode | gain sharing, NOM | gain sharing |
| Monitors | "Automix the monitor sends too": off, on | off |

The weight biases the member's detector in both modes: a member with +6 dB
of weight counts as 6 dB louder than it is. In gain sharing the weight is
the priority: a chair microphone at +12 dB weight takes 80 % of the gain
from a member that talks at the same level (−1.9 dB against −14 dB), and
the gains still add up to 1. So gain sharing has no Chair switch of its
own; the Chair switch acts in NOM mode only. Membership is structure
(`Edit::SetAutomixMember`).

The time constants and the off attenuation are fixed, not controls: one
set suits every speech use ([Detector](#detector), [NOM gate](#nom-gate)).

| Constant | Value | Name in `lambda_dsp::automix` |
| --- | --- | --- |
| Detector attack | 5 ms | `ATTACK_MS` |
| Detector release | 50 ms | `RELEASE_MS` |
| Level floor | 1e-5 (−100 dBFS) | `LEVEL_FLOOR` |
| Participation ramp | 5 ms, linear | `base::MUTE_RAMP_MS` |
| Noise floor rise | 6 dB per second | `NOISE_RISE_DB_S` |
| Noise margin | 10 dB | `NOISE_MARGIN_DB` |
| Gate hold | 500 ms | `HOLD_MS` |
| Gate off attenuation | −15 dB | `OFF_DB` |
| Gate opening | 5 ms, linear | `OPEN_MS` |
| Gate closing | 200 ms, linear | `CLOSE_MS` |
| NOM gain slew | 20 ms for 0 to 1, linear | `NOM_SLEW_MS` |
| Open reading (gain sharing) | −10 dB | `OPEN_DB` |

## Signal flow

Per frame `n`, for a group with members `i = 0 … N−1` in member order:

1. **Detector** of each member: the square of its input, a one-pole
   mean-square follower with attack and release, and (for NOM) its noise
   floor ([Detector](#detector)).
2. **Participation** `p_i`, the 5 ms ramp toward 1 while the member takes
   part, toward 0 while it does not ([Participation](#participation)).
3. **Weight** `w_i`, one frame of the weight smoother; the weighted level
   `l_i = w_i · r_i`.
4. **The group's pass**, in member order: the gain `g_i` of each member by
   the mode ([Gain sharing](#gain-sharing), [NOM](#nom)).
5. **Gain**: `y_k = F(round(s_k · g_i))` on every side `k` of member `i`.

There is no look-ahead and no extra delay: the gain of frame `n` comes from
the levels of frame `n`.

## Equations

`F` is the flush of `spec/dsp/base.md` (values below 1e-20 in magnitude
become 0). `round` is the rounding of an `f32` operation. Coefficients are
computed in `f64` and stored as `f32`; `fs` is the rate in Hz.

### Detector

```
a_att = 1 − exp(−1 / (0.005 · fs))
a_rel = 1 − exp(−1 / (0.050 · fs))
x_i[n] = max over the sides k of the member: s_k[n]²
a      = a_att if x_i[n] > m_i[n−1] else a_rel
m_i[n] = F(m_i[n−1] + a · (x_i[n] − m_i[n−1]))
r_i[n] = sqrt(m_i[n]) + ε,  ε = LEVEL_FLOOR = 1e-5
l_i[n] = round(w_i[n] · r_i[n])
```

`s_k[n]` is the member's signal at the automix point
([Engine placement](#engine-placement)). `m` is a mean square, so `sqrt(m)`
is an RMS-like level in linear amplitude: two members at the same level
have the same `r`, and the gain law works in amplitude, so two equal
members each get `0.5` (−6.02 dB), not `0.707`.

The attack is fast so that a new talker's first syllable reaches full gain
in about 10 ms. The release of 50 ms on the mean square lets the level fall
by about 8.7 dB per 100 ms, so a talker who stops hands the gain to the
next one within about 0.2 s.

The noise floor (NOM only; it runs in both modes, so a change of mode
finds it settled):

```
ρ      = 10^(6 / (20 · fs))                 (NOISE_RISE_DB_S per second)
v_i[n] = min(r_i[n], round(v_i[n−1] · ρ)),   v_i[−1] = ε
c_i[n] = r_i[n] ≥ round(M · v_i[n]),          M = 10^(10/20)  (NOISE_MARGIN_DB)
```

The floor follows the level down at once and rises 6 dB per second, so it
settles on the quietest level of the last seconds: the room noise on that
microphone, which the pauses of speech uncover several times a second.
`c_i` (clear) is true while the member is 10 dB or more above it. A
sustained tone with no pause raises the floor to itself and closes its own
gate after about 2 s; speech has pauses.

### Participation

A member takes part (`t_i`) while the group is on, the member is not
bypassed, and its strip is not muted (the acting mute: its own mute, a DCA
mute or a mute group). `p_i` is the 5 ms linear mute ramp of
`spec/dsp/base.md` (`Mute`), with target 1 while it takes part and 0 while
it does not. So a change of group on, bypass or mute crossfades the member
between its automix gain and unity in 5 ms.

A muted or bypassed member therefore leaves the group: it passes at unity
gain, its contribution leaves the sum (gain sharing), and its gate counts
as closed (NOM). A group that is off passes every member at unity.

### Weight

```
w_i[n] = Smoother(10^(weight_db / 20)), linear, 20 ms
```

Weight 0 dB is exactly 1.0.

### Gain sharing

```
c_i[n] = round(p_i[n] · l_i[n])
S[n]   = c_0[n] + c_1[n] + … + c_{N−1}[n]           (in member order, from 0.0)
R[n]   = 1 / S[n] if S[n] > 0, else 0
q_i[n] = round(c_i[n] · R[n])                         (the share, 0 to 1)
g_i[n] = round(1 − round(p_i[n] · round(1 − q_i[n])))
```

Properties that an implementation MUST keep:

- **Range.** `0 ≤ q_i ≤ 1` (because `c_i ≤ S`) and `0 ≤ g_i ≤ 1`: the
  automix never adds gain.
- **Unity sum.** With every member taking part (`p_i = 1`), `Σ g_i = 1` up
  to rounding.
- **One member.** `q = 1`, so `g = 1`: the member passes unchanged.
- **Silence.** No division by zero: `r_i ≥ ε > 0`, so `S > 0` whenever a
  member takes part. When nobody takes part, `S = 0`, `R = 0` and every
  `g_i = 1 − p_i = 1`. With every member silent, the gains settle to the
  shares of the weights, `w_i / Σ w_j`: equal shares with equal weights.
- **Order.** The sum runs in member order, so the result is the same for
  any worker count.

An implementation MAY compute the share `q_i = c_i / S` with a divider per
member instead of one reciprocal per frame; the tolerance covers it.

### NOM

#### NOM gate

Per frame, in this order (`T` = 10^(threshold_db / 20), `H` = round(0.5 ·
fs) frames, `off` = 10^(−15/20)):

```
L[n]      = max of l_j[n] over the members with t_j      (0 with none)
want_i    = t_i and c_i[n] and l_i[n] ≥ round(T · L[n])
hold_i    = H if want_i, else max(hold_i − 1, 0)
open_i    = t_i and hold_i > 0
```

**Last microphone.** `last` is the member whose `open_i` became true most
recently (in member order when several do in one frame, the last of them;
none at the start). When no member is open after the step above and `last`
takes part, `last` stays open (`open_last = true`); a member that stops
taking part is no longer `last`. An implementation keeps `last` as a flag
of each member, not as an index of the group: when the member list
changes (a member leaves, joins or moves), the flag stays with its member,
and a member that leaves takes it with it, so no group is left with a
`last` that names another member or none that exists.

**Chair.** When a chair member is open, every member that is not a chair is
closed for this frame (`open_i = false`); its hold keeps counting, so it
opens again at once when the chair closes, if it is still within its hold.

```
K[n]      = the count of open members (at least 1 for the NOM gain)
nomT[n]   = 10^(−step_db · log2(K[n]) / 20)         (1 for K = 1)
nom[n]    = nom[n−1] moved toward nomT[n] by at most 1 / (0.020 · fs)
gateT_i   = 1 if open_i else off
gate_i[n] = gate_i[n−1] moved toward gateT_i: up by at most (1 − off) / (0.005 · fs),
            down by at most (1 − off) / (0.200 · fs)
g_i[n]    = round(1 − round(p_i[n] · round(1 − round(gate_i[n] · nom[n]))))
```

`nomT` is computed in `f64` when `K` or the step changes, and stored as
`f32`. A gate starts closed (`gate = off`, hold 0) and `nom` starts at 1.

Properties that an implementation MUST keep:

- **Range.** `off · nom ≤ g_i ≤ 1` for a member that takes part; `g_i = 1`
  for one that does not (`p_i = 0`).
- **NOM law.** With `K` members open and settled, each open member has
  `−step · log2(K)` dB: 2 open at the default step, −3 dB each, so their
  power sum is that of one (within 0.01 dB).
- **Last microphone.** After the first gate opens, at least one member that
  takes part is open while any takes part.
- **One member.** A lone member that talks is open with `K = 1`, so 0 dB.

The threshold is relative to the loudest member (the group's level), so a
member opens when it is within `threshold` of the talker: two people who
talk together both open, and the bleed of the talker into the next
microphone (usually 10 dB or more below) does not. The noise test keeps the
gates of a silent room closed. The 500 ms hold bridges the pauses between
words, and the slow close (200 ms) makes the 15 dB step inaudible. These
defaults suit a panel of 2 to 8 talkers.

### Fixed-point ranges

For a fixed-point implementation, the values stay in these ranges with an
input of at most ±2.0 (6 dB over full scale):

| Value | Range |
| --- | --- |
| `x`, `m` | 0 to 4 |
| `r`, `v` | 1e-5 to 2 |
| `w` | 0.251 to 3.98 (±12 dB) |
| `l`, `c` | 0 to 8 |
| `S` | 0 to 512 (64 members) |
| `q`, `g`, `p`, `gate`, `nom` | 0 to 1 (`gate` and `nom` from 0.178 and 0.0156) |
| `hold` | 0 to 48 000 frames (an integer) |
| `K` | 0 to 64 (an integer); `nomT` is a table of 64 entries per step |

`m` needs about 40 dB below the floor `ε²` (1e-10, −100 dBFS) of
resolution, so that a member at the noise floor still has a level: a
fractional format with 36 bits or more, or a block-floating format. `R` is
large when `S` is small; compute `q` as a quotient of `c` and `S` (both
non-negative, `c ≤ S`), not as `c · R` in fixed point. `ρ` is 1 + 1.44e-5
at 48 kHz: keep `v` in a format with at least 24 fractional bits, or step
it once per 16 frames by `ρ^16`.

## Engine placement

These rules are the engine's, not the kernel's; the Qubit role follows them
too.

- **Where it acts.** On a member channel, after the inserts and before the
  mute and fader. So the fader still sets the mix level. By default the
  automix gain comes **after** the pre-fader tap, as an Avantis keeps its
  monitor sends outside the automixer: pre-fader sends (monitor mixes), the
  pre-fader meter, PFL, pre-fader direct outputs and keys at the pre-fader
  tap take the signal before the automix gain, so a monitor mix does not
  pump with the other microphones. The post-fader taps (post-fader sends,
  AFL, post-fader direct outputs and keys, the mix) have it. With the
  group's switch **"Automix the monitor sends too"** on, the gain comes
  before the pre-fader tap, and the pre-fader taps have it too. The
  pre-insert tap never has it. The mute comes after the gain, so a muted
  member also leaves the group (above).
- **Time alignment.** The detector must see every member at the same moment
  of the input. Members can have inserts of different latency (a limiter,
  a plug-in), so the engine delays each member after its inserts by the
  longest real insert latency of the group's members less its own (the
  *alignment pad*), before the detector and the gain. Then every member's
  signal at the automix point has the same latency. The pad adds to the
  member strip's latency, as the inserts do; latency compensation counts
  it, and because a bus that sums the members would pad them to the same
  latency anyway, it adds no output latency there. Uncompensated FX count
  with their real latency here.
- **Order.** The gains of frame `n` need the detectors of every member at
  frame `n`. The engine runs a group's members in one task: first each
  member up to the automix point, its pad and its detector, then the
  group's pass, then each member's gain and the rest of its strip. So the
  result is exact, frame by frame, with no lag, for any block size and
  worker count.
- **Setup changes.** A change of mode or of the monitor switch is an edit
  and a new plan; every member's strip fades down and up for it (5 ms each
  way), so neither the mix nor a monitor send steps.
- **Placeholders.** An engine that does not run the automix
  (`Capabilities::automix` false) keeps the groups in the show and passes
  every member at unity gain, with no pad.

## Meters

Each member reports, per block, its automix gain reduction
(`−20 · log10(min g_i)`, the largest in the block, in positive dB) and
whether it is open (`StripMeters::automix` and `automix_open`): in NOM mode
its gate was open (`open_i`, after the chair rule) at a frame of the block;
in gain sharing its gain was −10 dB (`OPEN_DB`) or more at a frame of the
block. A member that does not take part reads 0 dB and not open.

## Latency

0 frames at 48 kHz and 96 kHz. The alignment pad is the engine's, not the
kernel's.

## Stereo behaviour

A stereo member has one detector, which reads the larger square of its two
sides, and one gain on both sides. A group may hold mono and stereo
members; each member counts once.

## Reset and warm-up

A new member has `m = 0`, `v = ε`, its gate closed with hold 0, its weight
settled at the show's value, and its participation settled at the show's
state (at an engine start) or rising from 0 (a member that joins a running
group, so it fades in over 5 ms). A new group has `nom = 1`; a new member is not `last`.
With a steady input, the detector settles to within 0.1 dB in about 35 ms
(attack) or 350 ms (release).

## Vector tolerances

`spec/vectors/automix.cbor`, operation 16. A case holds the input planes of
every member in member order (a stereo member has two consecutive planes)
and the expected output planes in the same order. Its parameters are:

| ID | Key | Value |
| --- | --- | --- |
| 1 | `members` | the member count N |
| 2 | `mode` | 0 gain sharing, 1 NOM |
| 3 | `threshold_db` | the NOM threshold, dB |
| 4 | `nom_step_db` | the NOM step, dB |
| 10 + i | `width_i` | the sides of member i, 1 or 2 |
| 30 + i | `weight_i` | the weight of member i, dB |
| 50 + i | `active_i` | 1 if member i takes part, 0 if not |
| 70 + i | `chair_i` | 1 if member i is a chair, 0 if not |

Events change `weight_i` (ID 30 + i), `active_i` (ID 50 + i) or `chair_i`
(ID 70 + i) before the named frame. Each member starts with its listed
weight and participation settled, then processing starts at frame 0 in the
listed blocks (1, 31, 480 and 512 frames in turn, cut at events), so the
result must not depend on the block size.

Each case MUST meet:

- every sample: `|e| ≤ 1e-6 + 1e-5·|r|` (code 0);
- every output finite and below 4.0 (code 8);
- in `two_equal`, member 0 is turned down by 6.0206 dB ± 0.01 dB over the
  last 100 ms (code 4);
- in `nom_two_open`, member 0 is turned down by 3.0 dB ± 0.01 dB over
  the last 100 ms (code 4).

The gate decisions are comparisons: an implementation whose levels differ
from the reference within the tolerance can open a gate one frame earlier
or later at a crossing. The NOM cases keep their levels far from every
crossing, so that does not happen in them.

The cases, at both rates. Gain sharing: `one_member` (one member passes
unchanged), `two_equal` (two members at the same level), `one_talks` (a
talker and a member 50 dB below it; the sum of the gains stays 1),
`silence_then_talk` (three silent members, then one talks: the gain rises
from the equal share 1/3), `weights` (two equal members, a weight of +6 dB
on member 0, then a change to −6 dB), `leave_and_return` (three members;
member 1 stops taking part and takes part again, as for a mute or a
bypass), `stereo_member` (a mono and a stereo member) and `group_off`
(every member stops taking part). NOM: `nom_two_open` (two equal talkers:
both open, −3 dB each), `nom_one_talks` (a talker opens, a member 30 dB
below it stays closed at −15 dB), `nom_last_mic` (the talker stops: its
gate stays open as the last microphone), `nom_chair` (two equal talkers,
member 1 a chair: member 0 closes; then the chair stops taking part and
member 0 opens again).
