# Lambda UI design

Status: implemented 6 November 2026; mix mode (§4.1), the verbs (§3.1),
names, the layer drag and the effect views (§5.1) 9 November 2026; the
Meters screen, the clip latch and the cue and output meters (§5a), DCA and
mute groups (§4.2), the cue monitor controls (§4), the preset library
(§5.2), Go, Undo recall, scene notes and the scene lock (§6b), and soft
keys, the keyboard map, typed values (§3.2, §3.3) and the DCA spill (§4.3)
10 November 2026; the selection of many strips (§3.4) and the routing
overview (§6a) 10 November 2026; the insert menu, the IN button and the
drag of an FX (§5.3) 10 November 2026; the mixer bank (§4: the column
head, the source row, the processing block, the Solo key) and the scene
block of the soft key bar (§3.2) 30 November 2026; settings safety (§2.2:
two steps, result lines, reasons on a press), the Setup rail, sub-tabs
and cards (§6) and the Screen panel (§3) 30 November 2026; text and
number entry on glass (§3.3: the number pad, number fields, the PIN pad,
the on-screen keyboard) and the guard's Cancel and time (§2.2) 30
November 2026. It
replaces the Quanta Bench style (one monospace face, hairline columns,
inverted selection). The style is
Superposition's (`../superposition/docs/ui-design.md`), after T3 Code's
dark theme. The layout of the strip page follows the processing view of a
console such as the A&H Avantis.

The current 1920 × 1080 live console is in `web/src/screens/Console.tsx`.
It shows up to 12 strips per bank and pins the first main bus on the right.
The strips have faders, mutes and post-fader meters.
Audio status, link state and access are separate. Offline uses the same
strips without meters. Demo is a separate simulated surface in
`web/src/App.tsx`. The rest of this document describes the target design.
Only the controls listed in architecture section 9 currently reach an engine.

## 1. Decisions

1. One style with Superposition. The colours are those of
   `sp-ui::design::tokens`, one to one.
2. Near-black surfaces, cards with hairline borders and 10 px corners, one
   blue accent for selection and primary actions. Inter for text, IBM Plex
   Mono for levels, routes, counts and key hints. Sentence case.
3. A state is a word beside a dot, never colour alone: Ready (success),
   Bypassed, Disabled and Not running (faint), Waiting and Connecting
   (warn), Rejected and Missing (fault).
4. The strip names live in the name bar at the bottom of every screen.
   Each mixer column also has its strip's number and name at its head.
5. Every channel and every bus has eight insert positions
   (`STRIP_INSERTS`). A mixer column shows them in a processing block of
   one fixed height on every column: an EQ picture over a row of insert
   tiles (§4). More than two other FX show as `+N`. The strip page shows
   all eight.
6. As on a console, the mixer shows one layer of strips at a time, chosen
   on the layer rail. The operator makes the layers and puts any strip on
   any column. A layer has no name: it is called by its place, `A`, `B`,
   `C` and on (`AA` after `Z`). The layers and the layer size (8, 12 or 16 columns) are in
   the show (`Layers`, show key 16), so every UI on the engine sees them.
   Which layer shows, and edit mode, are UI state.
7. The Scenes screen has the full scene controls. The soft key bar has
   the next scene, ‹, › and Go at its right end, on every screen where it
   shows (§3.2). That Go is the Scenes screen's Go: the same request, the
   same rule and the same access.
8. Only meters move. Hover and popover fades are off.

## 2. Tokens

`theme/mod.rs` is the only source of colours, sizes, radii and fonts. Its
test checks that every text pairing that the UI draws meets WCAG AA. Dim
text is not drawn on the hover fill or the grey chip fill, where it fails.

Radii: 4 px chips and tracks, 6 px controls and slots, 8 px name tiles and
tabs, 10 px cards, banners and popovers.

Type (16 px text on a 22 px line):

| Role | Face | Size | Use |
| --- | --- | --- | --- |
| Body | Inter 400 | 16 | most text |
| Strong | Inter 600 | 16 | strip, bus and FX names |
| Title | Inter 600 | 18 | card, section and popover titles |
| Label | Inter 400 | 14 | captions, slot names |
| Wordmark | Inter 600 | 20 | the wordmark, the strip page name |
| Mono | Plex Mono 400 | 14 | levels, routes, counts, readouts |
| MonoSmall | Plex Mono 400 | 12 | fader and meter scales only |
| Display | Plex Mono 400 | 28 | one value in a pad, a pairing code |
| Key | Inter 400 | 22 | a digit or a letter on a key of a pad or the on-screen keyboard |

Heights: top bar 64 px, banner 62 px (a 56 px card that holds 52 px
actions), name bar 84 px, the soft key bar 64 px (keys 52 px), buttons,
tabs, actions, Mute and Solo 52 px (`CONTROL`), toggles, pickers, fields,
list rows and status rows 48 px (`ROW`), chips 24 px. Stacked rows have an
8 px gap. The fader cap is 38 × 22 px, a slider thumb 16 × 28 px, a mono
meter 10 px and a stereo meter two 8 px bars. An EQ handle has an 11 px
radius. The least mixer column is 108 px; a pinned column (Main, the
mix) is 132 px. A form popover is 440 px wide. A key of the number pad
and the PIN pad is 68 px high, a key of the on-screen keyboard 60 px.

### 2.1 One set of sizes, and the display scale

There is one UI, for a finger, a mouse and a keyboard. It has one set of
sizes, the sizes above. There is no mouse density and no touch mode. On a
15.6-inch 1920 × 1080 screen one pixel is 0.18 mm, so at 100 % a button
is 9.4 mm high and a capital of body text is 2.1 mm. The smallest window
that the UI supports is 1920 × 1080 layout pixels. This UI has no phone
layout: a phone UI is a separate product. A window under 1920 × 1080
gets the same layouts; the rules below for narrower windows (from
1024 px) stay as they are, and nobody tunes or checks them.

- Every control that acts during a show is at least 48 × 48 px
  (`TARGET`). A control drawn smaller (a chip that a click opens, a typed
  reading, the preamp gain reading, an IN button) takes the pointer in at
  least 48 × 48 px around its centre (`theme::hit`); a control that lays
  out smaller grows to it (`theme::least`). `tests/touch.rs` walks every
  screen and popover of a show and checks this.
- A mixer column folds its insert slots to one summary row (§4), and the
  mixer pages its columns when they do not fit at 108 px (§4).
- **The fader has the largest share of a column**: every fader that the
  mixer shows (strips, Main, Cue, the sends of a mix, a DCA spill, the
  personal mix) has at least 40 % of its column's height
  (`strip::FADER_SHARE`). Its room comes from the controls over it: PFL
  and AFL share one row; a column has no Mix button (the name tile's Mix
  chip is the one way into a mix); in a mix a column folds its input
  meter and its insert summary, and a send's Remove, LCR share and
  surround position are in the strip page's mix column; the pan row
  folds while the fader would keep less than half the column with it
  (pan stays on the strip page and in the typed value); the page buttons
  sit at the rail's foot, not over the columns; and under a window
  height of 900 px the soft key bar folds to a "Soft keys" switch in the
  top bar (§3.2). A 1920 × 1080 window at 100 % or 85 % keeps the bar.
- A popover stays 12 px inside the window, and above the soft key bar
  and the name bar while that leaves it 480 px; it is as tall as that
  room lets it be, and its contents scroll when they are taller, from
  the frame after the one that found them too tall (`widgets::popover`).
  A list in a popover takes a share of that room
  (`widgets::popover_room`: the soft key editor's key list and target
  lists); a list on a Setup page takes the free height of the page
  (`widgets::free_height`: the MIDI targets of a new binding).
  A long list in a popover (the Monitor popover's 40 solo-safe switches)
  is a sub-list that scrolls, with the important switches above it.
  While the on-screen keyboard shows (§3.3), a popover moves up above
  it as far as the top bar lets it; its height and its rows stay, so the
  field in it keeps the focus, and Done closes the keyboard to show what
  it still covers.
- A list row keeps its label whole: when the label and its detail do not
  both fit, the detail goes to the hover. A screen paints inside its
  panel only, never over the top bar or the name bar.
- The top bar's items have a priority: the engine status, the mix or
  spill state with its exit and the safety states with their actions
  always show whole; then the tabs; then the rest. It fits them by these
  steps, each keeping the ones before: shorter words, the tabs into the
  screen menu, the states into "N warnings", a second row, a third row.
  The tabs fold only when the first row has no room for them. A take
  that runs is the red dot and its time in the first row. A Mix client's
  top bar has none of the engine's
  recorder, soundcheck or other operators' states, and it gets no
  operator notices (no banner of the engine or of the host program); a
  View client gets them with no action.
- The strip page shows the used insert blocks, the first free one and
  the selected one, as the mixer folds its slots, with gaps that keep the
  finger areas of IN and the menu button apart; the mix column stays at
  the right (§5). Under a page height of 1200 px the blocks stand in a
  column at the left. A wide effect view puts its graph (EQ) or curve and
  meters (dynamics) at the left and the controls at the right, so a
  band's Shape, Frequency, Gain and Q, or a compressor's threshold,
  ratio, attack, release and gain reduction, show without a scroll. An
  effect control is one row: the name, the track and the reading.
- A knob or a value box takes a drag, the wheel and the arrow keys; a
  tap brings it to the touch-and-slide fader beside the view's meters,
  which moves finely, and a tap on that fader's reading opens the number
  pad (§3.3). A click does not open the pad on the knob or the box.
- A banner is two lines high and its message wraps to two lines, so it
  is not cut.

The display scale (`DisplayScale`, in the top bar's Screen panel, §3) is
the only size control: 85 %, 100 % (the default), 120 %, 150 % or
200 %. It is the zoom of the egui context, so the text and every control
grow together, and the layout has the window's size divided by the scale.
Every size in this document is in layout pixels. The Screen panel shows
every step and takes only those that leave at least 1920 layout pixels
of window width (`DisplayScale::fits`): on a 1920 px window 85 and
100 %; 120, 150 and 200 % are faint, with the line "120 %, 150 % and
200 % need a wider window."; on a 3840 px window every step. A scale that leaves less (a stored value of an older
version, or a narrower window) falls back to 100 % with no error. After a change a prompt asks "Keep this size?"
with Keep and Go back; with no answer in 10 s, or on Esc, it goes back to
the scale before the change (`setup::scale_prompt`). On a 1920 × 1080
screen:

| Scale | Layout | Buttons | Capital of body text | The mixer |
| --- | --- | --- | --- | --- |
| 85 % | 2259 × 1271 | 44 screen px | 1.8 mm | 16 columns, Main and Cue on one page |
| 100 % | 1920 × 1080 | 52 screen px | 2.1 mm | 12 columns, Main and Cue on one page |

120, 150 and 200 % are for screens with more pixels (3840 × 2160 at
200 % lays out as 1920 × 1080). The
desktop app keeps the choice in `ui-display-scale` in its data directory,
the web client in the browser's `localStorage`; a stored word of an
older version, such as `120 %`, still loads. A stored touch mode of an
older version (`ui-touch-mode`, `lambda-ui:touch-mode`) has no meaning and
stays unread. egui's own zoom keys (Ctrl with +, - or 0) are off, so the
scale of Setup is the one zoom of the UI. A streamed plug-in editor keeps
whole screen pixels at every scale (§5, the plug-in card).

### 2.2 States and actions

States read from across a dark room, in words or shape and colour:

- **A lit toggle fills solid** with its colour, its word in dark text (the
  accent with white text): a strip's own Mute (warn), a lit PFL or AFL
  (info), a lit pick. A lit `Text` toggle (A, B, On) fills grey.
- **A strip that a mute group or solo in place mutes**, and not its own
  Mute, says so in its Mute button: `Muted · Toms`, or `Muted · SIP`, in
  the warn tint with a warn border (`widgets::caused_at`), never the solid
  fill of its own Mute. Its name tile has the same words in a tinted chip
  (the group's name alone where the tile is narrow); its own Mute is a
  solid `Mute` chip, a solo a solid `PFL` or `AFL` chip. A tile flag shows
  only where it fits whole; it never runs into the next tile.
- **The selected strip**: its column card and its name tile have an accent
  wash and a 2 px accent border.
- **Safety states come first.** Solo in place, the generator, talkback
  (held or latched) and the virtual soundcheck each show their mark and
  their one action (Disarm, Turn off, Return to live) whole, first in
  the top bar, before any other state or item gets room
  (`signals::safety_row`). On one row they keep their full words and the
  bar folds its other items first; on a narrow bar's second row they take
  short words (`SIP Cue B`, `Generator on`, `Soundcheck`) when the full
  ones do not fit, and when even those do not, one "N warnings" switch
  (fault) opens the list of every state with its action. A take that runs
  shows its red dot and time in the first row; a recall fault and the
  show recovery are banners, whole width, with Details when the message
  does not fit; the lock covers the whole UI. Nothing of a safety state is
  ever cut or off screen, from 1024 px up.
- **One grammar for a switch** (`widgets::toggle`): off has a fill, a
  visible border and full-strength text; on fills with its colour;
  disabled is faint text in a faint outline with no fill, its reason on
  hover and on a press (below), and a
  disabled switch that is on keeps a dimmed border of its colour.
- **A disabled control gives its reason on a press.** A finger has no
  hover. A press on a disabled shared control (an action, a button, a
  switch, a choice, a list row, a picker) shows its hover text as a line
  of text beside it for 4 s (`widgets::Hint`, `widgets::reason_line`);
  `hint` is the hover text of every control, and `why` is a reason that
  only a disabled control gives. A mixer tile that shows a short state
  word (`Byp`, `N/A`) shows the long one in the same line on a press.
- **One look for every exclusive choice** (`widgets::choice`,
  `widgets::segmented`, `widgets::tabs`): parts side by side with every
  word, the picked one filled with the accent: a send's tap `Pre | Post`
  (so it never reads like the Mute above it), a channel's `A | B`, ramp
  times, modes, formats, units and the tabs inside a screen. A white fill
  is for a switch that is on, never for a choice.
- **Scales are signed**: the fader marks read `+10`, `0`, `-10`, `-20`,
  `-40`, `-60` and the meter marks `0`, `-6`, `-12`, `-20`, `-40`, so a
  fader mark never reads as the meter's dBFS beside it.
- **A typed value is read as meant or not at all**
  (`widgets::read_value`): a number with a unit of its scale (before a
  space or not), `2k`, `1k2` and `2 kHz` for hertz, a pan side before or
  after the number (`L30`, `30 L`); an unknown unit, a thousands comma
  (`1,500`), a side with a sign (`L-30`) or a second number shows "Cannot
  read". The number pad refuses a value outside the control's range,
  with the range in words (`300 is out of range: 0 to 254.`).
- **Actions** (`widgets::action`) are small buttons, one look per kind on
  every screen (`ActionKind::of`, from the label's first word): quiet
  (a hairline border on the base fill), primary (Recall, Store, Record,
  Stop: the accent fill) and danger (Remove, Delete, Revoke, Forget: fault
  text and border; while it waits for its second click, the fault fill).
  The two-step confirmation keeps the look of the action it confirms.
- **Every destructive action takes two steps** (`widgets::two_step`): an
  action whose label starts with a danger word, and Restart VM and Reset
  pairing. The first tap arms it and shows its confirm label (`Confirm
  remove`) with Cancel beside it, so a finger has a way out; the second
  tap acts. Cancel, Esc, another section of Setup, another armed action,
  or 10 s with no second tap (`widgets::ARMED_TIME`) disarms it. It is
  one widget for every guard. Where the action stops the audio or takes
  something out of the show (Restart the engine, a rate change, Restart
  VM, Remove from show, Remove surface, Reset pairing), a line next to it
  says what it does before the first tap (`widgets::guard_note`); while it
  is armed the line reads "Tap again to confirm." first, in the fault
  colour. A label names no key: `Cancel`, not `Cancel  Esc`; Esc still
  works (below).

## 3. Frame

Top bar, left to right: `λ Lambda`, the show name with its channel and bus
counts, the scene reading (a show with scenes: `Last 11 Intro · Next 12
Interval`, the last recalled scene and the next scene by number and name,
each name cut with an ellipsis at 120 px; `Last –` before a recall, `Next –`
with no next scene; a click opens the Scenes screen), the screen tabs, the verbs Copy, Paste and Reset with the armed
verb and the clipboard in words (§3.1), "Soft keys…" while the show has no
soft key (§3.2), while more than one strip is selected, the count (§3.4),
while a mix or a group mix is active, the mix state (§4.1, §4.2), while a
spill is on, the spill state (§4.3), while the generator or talkback
is on, its state with Turn off (§4.4), and while a recording runs, a fault
dot and `Recording 0:12:34` in the fault colour; a click on it opens the
Recorder screen (§6c); and while the virtual soundcheck is on, a warn dot
and `Virtual soundcheck: 24 channels on playback` with Return to live; a
click on the words opens its panel on the Patch screen (§6a).
At the right: the readouts that warn, in mono (a DSP load from 85 %,
misses, underruns, a waiting transaction), then the engine pill (`PC ·
Online`, `Connecting`, `Offline`), and at the right end "Screen", which
opens the Screen panel.

The Screen panel (`screens/screen.rs`) holds what belongs to this screen
and not to the show: the display scale (§2.1) with its "Keep this
size?" prompt; "Lock this screen" and "Set a PIN…" (the surface lock,
§3.3; "Set a PIN…" opens the PIN pad of the next lock); and every
engine reading (DSP, misses, underruns, a waiting transaction, rate,
block, latency, workers), two to a row. The top bar has no room for the
readings at 16 px; a reading that warns stays in the bar. Lock is two
taps from every screen: Screen, then "Lock this screen". Each part is
local to the client, so every client has the whole panel; it opens with
no show too.

The engine status keeps its room first: the pill, Screen and the
readouts that warn always show. When the left part does not fit
in what is left, it leaves out, in this order (each step keeps the steps
before it): the show's counts; the clipboard words and "Soft keys…"; the
scene reading; the word "Lambda" (λ stays); the states, which move to
rows of their own, and the take's mark, which keeps its time; the tabs
and the show's name, which become a menu named after the screen
(`Mixer…`) with the list of screens; and last Copy, Paste and Reset,
which go into that menu, with a short pill (`Online`; the hover gives the
kind). From the left the first row holds λ, the wordmark, the show and
its counts, the tabs or the menu, the take's mark, the states, Copy,
Paste and Reset, the clipboard's words and the scene reading. Under it
the states go in order (a selection of many, the mix, the group mix, the
spill, the safety states, the armed verb), each in the row before while
it fits, else in a new row; the safety states take full words, short
words or one "N warnings" switch, the first that fits a row. The states
never leave the bar. Every part's width comes from the text layout of
this frame before anything draws, the fold is the first that fits the
width, and each part draws in the room measured for it: the same state
gives the same bar on every frame, and no part pushes another out.

Banners sit under the top bar, one per notice: a rounded card in the tint
of its level, the title in the level colour, the message, and its actions
at the right. On the Mixer and the Strip screens the faders keep their
room: one row shows the most severe notice, with "N more", which lists
every notice with its action, and "Hide" on a warning, which puts it away
on this client until its words change ("View only" cannot be put away).
When every notice is put away, a small "N hidden" in the row's place lists
them with their actions and Show, which brings a notice's row back. A
banner is as high as its finger-size actions. A limit of the protected pair
shows in the top bar only, not again in the Redundancy notice. A show
that the engine does not admit has a "Show" banner with the reason; for
the DSP budget it gives the numbers and what gives room ("Audio is
silent. DSP budget: the show needs 2.19 ms per block and the budget is
0.93 ms. A larger block, more workers or a higher budget give more room
(Setup, Engine).") and names the objects only when they are at most half
of the show's strips and FX (a list of most of the show does not say what
to change), with "Setup" and "Measure again" (two steps, as in the Costs
row). Another limit names the objects to change. A line of the UI itself, such as what a paste did, uses the
same banner as the engine's notice and replaces it: the title is the verb,
in the info colour, or in the warn colour when the UI refused. It stays
until Dismiss, Esc or the next notice.

Esc does the first of these that applies: it closes the number pad
with no change (§3.3), closes the overlay, cancels a rename in place, disarms a two-step
action, disarms the verb, ends the spill, keeps only the primary of a
selection of many (§3.4), ends the mix, or dismisses the notice.

The name bar sits at the bottom of every screen. Each strip has a tile in
the mixer's layer, as wide as its column, and on the same page (§4): the strip colour as a top bar and a faint wash,
the number in mono and the name on the first line (one rule for the row:
when one name does not fit whole beside its number, no tile shows its
number; a name is never cut to make room for a number), the post-fader
level on the second (in its place, `Clip`
beside a fault dot while the strip's clip latch is set; a click on it
clears it, §5a), and flags (§2.2), each only where it fits whole: `Mute`
(solid warn) when its own Mute is on, `Muted · Band` or `Band` (warn tint)
when a DCA, a mute group or solo in place (`SIP`) mutes it, `PFL` or `AFL`
(solid info) when soloed, a fault dot when a rejection names it. A tile
108 px wide or more has a `Mix` button (52 × 36 px, its target 48 px
high) at the right of its second line, which makes the strip the active
mix (§4.1); it lights in the accent while it is. The tiles line up with
the mixer columns; empty columns are dashed. The main section's tiles and
the cue tile stay at the right. A click selects the strip; a double-click
opens it on the strip page. Ctrl-click (Cmd-click) and Shift-click select
many (§3.4); every selected tile has the accent ring.

Under the layer rail, the layer cell shows the shown layer's letter and
steps to the previous (‹) or next (›) layer, so the layer changes from
every screen. During a spill it shows the page, `1/2`, and steps the
pages. In
edit mode the tiles and empty columns have a dashed accent outline, and a
click on one opens the strip picker for its column. A tile also drags onto
another column of the layer: the column under the pointer has an accent
ring and says "Move here", and the drop swaps the two columns (one
`PutLayer`), so an empty column takes the strip and leaves its own column
empty.

### 3.1 Copy, Paste and Reset

As the verb keys of a console: a click on Copy, Paste or Reset in the top
bar arms the verb (`View::verb`, UI state), and the next click on a target
does the verb in place of the target's usual action. The armed verb's
button is lit, and the words beside it say what to click (`Paste EQ 4 from
Vox insert 2: click insert positions`); with no verb armed they name the
clipboard (`Clipboard: …`). Valid targets have an accent ring, a wash on
hover and a hover that says what a click does; other controls work as
usual. Copy disarms after one target. Paste and Reset stay armed for many
targets until Esc or a second click on the button. Paste needs a
clipboard; Paste and Reset need the link.

The targets:

- An insert: a slot of a mixer column, or an insert block of the strip
  page. Copy and Reset need an FX there; Paste takes any position that the
  strip has.
- A strip's processing: its name tile, or its name in the strip page
  header. That is every insert, and for a channel its trim, polarity,
  stereo mode and width (stereo to stereo only), alignment and pan. Not its
  name, colour, fader, mute, solo, sends or patch.
- A strip's sends: its Mix button (column, tile chip, bus page), for Copy
  and Paste. Every send, with level, pan, tap and on.

The clipboard (`View::clipboard`) holds values, not the source's IDs, so it
works after the source is gone. It lasts for the session. Copy in the
insert menu (§5.3) fills the same clipboard. An insert and a
strip's processing are held as the model's preset types (`PresetFx`,
`StripPreset`), so a preset recall (§5.2) uses the same builders and rules
as Paste.

Each paste is one transaction, plus parameter sets where nothing structural
changes:

- An insert onto a position: an empty position gets a new FX at the
  strip's width; an FX of the same kind takes the values and the bypass
  (sets only); another kind is replaced (remove, then create). A plug-in is
  always replaced, so its state, values and latency reserve come whole.
- A strip onto a strip: position by position as above; a position that the
  copy has empty, or does not have, becomes empty. Then, from a channel to
  a channel, the input values and pan.
- Sends onto a strip: each send that the target lacks is added, and every
  copied send's level, pan, tap and on are set. A send that would make a
  loop (or to the strip itself) is left out, and the line names it. The
  target's other sends stay.

Reset sets an insert to the catalogue defaults of its kind, bypass off (a
plug-in only turns bypass off: its values are not in the catalogue), and a
strip's inserts so, with its input values (a bus: trim, polarity and
delay) and pan at the model defaults. It
removes nothing, and it is not on the Mix button.

Each action shows one line as the notice: `Copied EQ 4 from Vox insert 2`,
`Pasted the processing of Vox to Kick`, or why it did not.

### 3.2 Soft keys

The code is in `screens/softkeys.rs`. The show keeps up to 24 soft keys
(`Show::soft_keys`, architecture §6), so every UI on the engine has the
same ones. A key has a label, an optional colour and one action:

- Toggle a switch: a mute group, a DCA's or a strip's mute, an FX bypass,
  a send's on, the cue dim or mono, a polarity or follow pan.
- Set a parameter to a fixed value, as the MIDI map's "Set to" (§6).
- A scene step (Go, Next, Previous, Undo recall), or recall one scene.
- Clear solo (one `ClearSolo` request).
- Mix: makes a bus, a channel, a DCA or a mute group the active mix (§4.1,
  §4.2), or ends it.
- Spill: spills a DCA (§4.3), or ends the spill.
- Soundcheck: while the virtual soundcheck is off, opens its panel on the
  Patch screen (§6a), where the operator starts it; while it is on,
  Return to live. `On` while it is on. A key of an older show that puts
  the channels on source A or B keeps doing so until it is changed: it
  switches each channel with a patch on that side that does not stay
  live, as the scene action and the Mackie key do, and is off (disabled)
  while the virtual soundcheck is on.
- Lock: the surface lock of this UI (§3.3, "Access and lock"), with the
  PIN set in the Screen panel, if any. `On` while locked; a hardware surface ignores
  it.

The soft key bar sits over the name bar on every screen, while the show
has a key. It does not fold on a 1920 × 1080 window, at 100 % or 85 %.
Under a window height of 900 px (`softkeys::FOLD_HEIGHT`) it folds: a "Soft keys" switch in the top bar
(in the screen menu when the bar has one row) shows or hides it, so the
faders keep their travel. At its left, over the layer rail, "Soft keys…" opens the
editor; the keys follow from the first column, in order, each at most a
column (112 px) wide, so the bar does not move the columns or the name
bar. A key has its colour as a top bar, its name (its label, or one made
from its action: `Band`, `Kick mute`, `Go`, `Recall 12`, `Mix Mon`,
`Spill Drums`, `Soundcheck`) with its keyboard key at the right (`F1`,
`⇧F1`), and under it its state in words. For a client that may recall
scenes (full access), while the show has scenes, the right end of the bar
holds the scene block, and the keys end before it:

- `Next scene` over the next scene's number and name (`12 Chorus 2`, or
  the cue of the active cue list; `No next scene`), and `· waiting` while
  a scene request of this client waits for its answer. A tap opens
  Scenes.
- ‹ and ›: the previous or the following scene becomes the next one (the
  Previous and Next requests); no recall.
- Go, 112 px, filled in the success colour while it acts: the Scenes
  screen's Go (`scenes::go`), with its rule (`scenes::can_go`): the link
  is up, the show has a next scene and no scene request waits. It needs
  no second click, as on Scenes. A Go soft key uses the same rule.

A key's state:

- A toggle: `On` or `Off` beside a dot. While on, the key fills with the
  warn tint (a mute, a DCA mute, a mute group) or the info tint.
- A fixed value: `Set` while the target holds the value, else `Not set`.
- Go: the next scene, `12 Interval`; with no next scene it says so and is
  off. Next and Previous: `Next: 12 Interval`. Undo recall: `Can undo`, or
  `Nothing to undo` and off.
- A recall: the scene's name, or `Last` (success) after it was recalled.
- Clear solo: `Solo · 2`, or `No solo` and off.
- Mix, Spill and Soundcheck: `On` while active (Mix and Spill in the
  accent).

A click on a key, or its key on the keyboard (§3.3), does its action: one
request (a parameter set, as one MIDI trigger of the same action; a scene
request; `ClearSolo`), or the change of UI state. A key that is off does
nothing. With no soft key the bar hides, and "Soft keys…" sits in the top
bar.

The editor is a popover: the keys as rows (`F1  Band`), "+ Add key", and
the form of the key picked or added. The form has the label (empty: the
name from the action, shown as the hint), the colour (the strip palette;
the first swatch is no colour), the kind of action (Toggle, Set to, Scene
step, Recall scene, Clear solo, Mix, Spill, Sources), and its target,
picked from the show: for Toggle and Set to, the object (mute groups,
DCAs, strips, Cue), then its switches, or its fixed values as the MIDI map
offers them (`Toggle mute, Kick`, `Set source to B, Vox`); a step; a
scene; a strip or group; a DCA; A or B. A kind that the show has nothing
for (no scene, no DCA) is off. "Add key" (a new key, at the end) or
"Save" sends one `PutSoftKey`; it is off while the key would not
validate, and the reason shows under it. A key of the show also has Move
left, Move right and Remove, then Confirm remove. The popover stays open
until Esc or a click outside.

### 3.3 Keyboard and typed values

Every key does what the pointer does on the same control, through the
same code. No key acts while a text field has focus, or while an overlay
or the pairing request is open; with Ctrl, Cmd or Alt held, no key acts
(those belong to the system and the browser).

| Key | Action |
| --- | --- |
| F1 to F12 | Press soft keys 1 to 12 |
| Shift + F1 to F12 | Press soft keys 13 to 24 |
| Up, Down | Move the selected column's fader by 0.5 dB, where the strip shows (below) |
| Shift + Up, Down | Move it by 0.1 dB |
| M | Mute or unmute the selected strip, where the strip shows |
| Left, Right | Select the previous or next strip of the shown layer (with none on the layer, the last or the first) |
| Page Up, Page Down | Show the previous or next layer, or page of a spill |
| Ctrl-click or Cmd-click | On a name tile, a column's free space or a routing row name: add the strip or group to the selection, or remove it (§3.4) |
| Shift-click | The same places: select the range from the primary strip (§3.4) |
| Esc | The first that applies of the Esc order (§3) |
| Enter | On a focused fader, slider track, touch-and-slide fader or number field (Tab): open the number pad. In the number pad: OK |

Up and Down act on what the selected column's fader is bound to: the
strip's fader, or in a mix the send that the fader shows (a missing send
stays missing: "+ Send" adds it). In a group mix, and for a strip out
of the mix, they do nothing. Down past -80 dB goes to Off; Up from Off
goes to -80 dB. Up, Down and M act only where the operator sees the
result: on the Strip screen, and on the Mixer while the selected strip's
column shows there (on the shown layer and page, or in the main section).
On every other screen, and for a column on another page, they do
nothing. Left, Right, Page Up and Page Down act on every screen: the
name bar shows the selection and the layer.

Up, Down and M act on every selected strip when more than one is
selected (§3.4).

While a preamp's gain or high-pass track has the focus (Tab), the arrow
keys step that value by one device value instead, and no other key of the
map acts (§5). While a rotary control of an effect view has the focus,
the arrow keys step it by a hundredth of its range (Shift: a thousandth),
and the mixer's arrow keys do not act (§5.1).

Space does nothing: a stray press must not change the show.

In a browser (`apps/lambda-web`), the browser can keep some function keys
for itself: F5 reloads the page, F11 is full screen and F12 opens the
developer tools, and Shift with them can do the same. Every soft key is on
the bar, so the pointer reaches each one.

**The number pad** (`theme::pad`) is the one way to type a number, for
a finger, a mouse and a keyboard. A click or a tap on a fader's level (a
strip, send, DCA or cue column), on a slider's reading, on the reading of
the touch-and-slide fader of a knob or a value box (§5.1), or on a
preamp's gain or high-pass reading, or Enter while the fader or the
track has the keyboard focus, opens it: a popover in the middle of the
screen over a dimmed backdrop, 420 px wide. Its title says what it sets
(`Kick level`, `Threshold`, `PTP priority 1`) and, at the right, the
range in the control's unit (`-60.0 dB to 0.0 dB`). Under it, the
display: the text so far in the Display role in a field with an accent
ring (the value now, faint, while it is empty), and a line for the
reason why OK does not take the text. Then keys 68 px high in three
columns: 1 to 9; then Backspace, 0 and OK; where the value takes them,
a row of the sign (−, or L for a pan), 0 and the point (or R for a
pan) over Backspace, Off (a fader) and OK. Under the keys, "Default"
at the left where the value has a default, and Cancel at the right.

The text reads as a typed value reads (§2.2): a number with an optional
unit (`-6`, `-6 dB`; `2k` or `2 kHz` for hertz; `1.5 s` for
milliseconds; a delay in its shown unit, so `12` is 12 m when the delay
shows metres), `L30`, `C` or `R30` for pan, and `off` or `-inf` for the
bottom of a fader. The minus sign (−) and the dashes (– —) read as a
minus, and a decimal comma as a point (`−6`, `-1,5`); no text can stop
the UI. OK is off while the text does not read ("Cannot read this…") or
is out of range (`12.0 dB is out of range: off to +10.0 dB.`), and the
reason shows under the display and on a press of OK. OK sets the
value as the same parameter set as a drag, and closes the pad. Default
sets the default (0 dB for a fader, the parameter's default for a
knob): the deliberate touch way to reset, as Ctrl-click (Cmd-click) on a
track is the mouse way. Cancel, Esc or a tap on the backdrop closes the
pad with no change. A hardware keyboard types into the pad: any text
(so `2k`, `L30` and `off` still type), Backspace, Enter (OK) and Esc
(Cancel); while the pad is open no key of the keyboard map acts. A
double-click or two quick taps on a fader's track do nothing, so a strip
at Off cannot jump to unity. A send that does not exist yet opens no
pad.

**Number fields** (`widgets::number`): every whole number of a form or a
Setup page is "− value +": two step buttons 52 × 48 px and the value
between them, one field with dividers. − and + step by the field's step
(1 for counts, ports, channels, PTP priority and domain, the scene
number, a MIDI channel and message number; 10 µs for a rack time; 16
frames for a latency reserve; 100 µs for the receive delay; 0.1 ms for a
fixed latency) and are faint at the ends of the range. A tap on the
value opens the number pad with the field's name and range, with no
Default. A mouse drag on the value steps it (a step each 10 points); the
wheel scrolls the page. With the keyboard focus (Tab) the arrow keys
step it, and Enter or a typed character opens the pad with that
character. Enter on the pad of "Move cue to place" also moves the cue,
as Enter in the old field did.

**The on-screen keyboard** (`theme::keyboard`) is for a console with no
hardware keyboard. It is a panel docked at the foot of the window, over
the soft key bar and the name bar, 12 px inside the window:

- It shows when a text field takes the focus by a touch (also a field
  that opens with the focus a moment after a tap on Rename). It does not
  show when the focus comes from a mouse click or Tab. A touch on the
  focused field brings it back after Done.
- It hides on Done, when the field loses the focus (Enter in a one-line
  field ends it), and at once when a hardware key is pressed: that key
  still reaches the field, so a hardware keyboard types as before.
- Its top row repeats the field's label (the field's hint) and its text
  with the caret, so the operator sees the text where the panel covers
  the field; at the right, "A hardware key hides this keyboard."
- Keys 60 px high: the letters (q to p with Backspace, a to l with
  Enter, z to m, - and . with Shift), then "123", Space, ‹ and ›
  (the caret) and Done. Shift is for one letter; a second tap holds it
  (`Caps lock`), a third lets go; while it is on the key fills with the
  accent tint and the letters show as capitals. "123" shows the digits
  and the signs that names and addresses need (`@ # % & ( ) - _ / . , :
  ; ' " + = ! ?`), and "ABC" goes back.
- A key gives the field egui's own input events in the next frame (the
  text, Backspace, the arrows, Enter), so every text field
  (`widgets::text_field`, the one text field of the UI) takes them with
  no code of its own; a press on the panel does not take the focus from
  the field.
- The program around the app turns it on or off (`View::keyboard`, as
  it sets the display scale): on in the desktop app, off in the web
  client, because a browser on a touch device brings its own keyboard.
  The number pad and the PIN pad are always on.

**Drags.** A fader, a slider or a rotary control moves relative to where
it is: a press does not move it. A drag moves it at full speed while the
finger (or the pointer) stays on the control, slower as it moves away to
the side of a fader or a rotary control or above or below a slider: a
tenth at 120 points away. Shift gives
a tenth too. A rotary control drags up and down, 200 points for its whole
range. A control with no travel (a very short window) does not move.

**Many touches.** Each fader (a strip, a send in a mix, a DCA, a main
bus, the cue level, the strip page's mix column) takes the touch that
starts on it and follows that finger until it lifts (`touch_drag`), so
several faders move at the same time. egui also turns the first touch
into the pointer; a fader that holds a touch ignores the pointer, so a
touch counts once. A mouse drag works as a finger does.

**Access and lock.** The UI follows this client's access
(`docs/remote-control.md`, "Client access"). View only: every control is
off, a "View only" banner shows, and a pointer that rests over the screen
gets the reason. Mix: only the Mixer, Meters and Connect screens show, and
the Mixer screen is the personal mix (`screens/personal.rs`), in mix mode
on one of the client's buses (§4.1): a column for each strip that can send
to the bus, with the send's On, its pan (stereo or LCR bus) and its level
on the fader, with the source's meter at the send's tap (pre-fader or
post-fader; a pre-fader send into a bus that takes it before the inserts
shows the pre-fader meter, and the meter's hover and accessible name say
"Meter: after the inserts") ("+ Send" in the place of On adds a missing send at Off; the
fader does nothing until the send exists), and the bus master pinned
at the right with its Mute and fader. A row of switches picks the mix when
the client has several buses. A column is at least 104 px wide, so a name
and its level show whole (the level alone, `No send` for a missing one).
Columns that do not fit page with ‹ and ›, and "Find…" lists every source
by name: a pick shows its page, so a musician reaches any source in two
taps. A bus shows only when its send exists (a mix client adds sends from
channels only). "Groups…" makes up to four groups of sources, named by
the musician and kept on the client as the display scale is (the browser's
storage, or a file beside the host's settings). With groups, the first
pages hold a fader for each group, paged as the sources are, at its
loudest member's send level with the meter of its loudest member now,
at that member's send tap. A
move sets its members' sends in one request (`personal::group_move`),
and the client keeps no level between moves. The group's level is the
level of its loudest member that is above Off; a move by d dB moves every
member that is above Off by d dB, each clamped to the range of a send; a
member at Off stays at Off, always, and so does a member between Off and
the link floor (-80 dB): it does not stop the others, and the group's
request names it at the level it has, so a console gang that links sends
does not move it either. The fader's travel
ends at the link floor: the group cannot take a member to Off, so no balance is lost; the
mix master's Mute silences the mix. A group with no member at or above
the link floor shows "Off" and its fader is inert, with the hover "Raise a source first"
(or "No member sends to this mix"). No request goes when no member
moves. A member with no send to the mix stays out; the editor offers the sources that send
into the mix and lists a member that no longer does as "no send", so it
can leave; a member that is gone from the show leaves its groups. A console gang that links sends still moves
its other members with a group's member, by design: the group's hover
says so. The single sources follow on the pages after. A group sends
only the requests its members' faders could, so access does not
change.
There is no layer rail, name bar, soft key bar, verb, scene reading or cue
column: nothing that the client cannot use. The surface lock (the
Screen panel, §3: "Set a PIN…" for an optional PIN, then "Lock this
screen"; or a Lock soft key) puts a modal "This screen is locked", 420
px wide, over the whole UI, with one line that says how to unlock and
that the audio is not affected: no pointer, key or soft key reaches it,
meters run on, and Unlock takes the PIN or, without one, two presses. It
guards against a stray touch, not an attacker.

**The PIN pad** (`pad::pin_pad`): a PIN is digits only, at most 8. The
lock dialog and "Set a PIN…" in the Screen panel have the same pad: a
row of dots (one circle for each digit of the PIN, filled for each digit
in; never the digits), then 1 to 9, Backspace, 0 and the confirm key
(`Unlock`, or `Set`), 68 px high, in three columns. A hardware keyboard
types digits, Backspace and Enter (the confirm key) into it. A wrong PIN
clears the dots and says "Wrong PIN. Try again." in the warn colour
until the next digit; the screen stays locked. Set with no digits sets no
PIN, so Unlock then takes two presses. As the PIN can only come from the
pad, a screen with no keyboard is never locked out
(`tests/entry.rs`).

**Connect.** Two columns of cards, as on Setup: "Engine" (the engine
that the session talks to, its state, this client's access and why a
link failed, with "Use this machine") and "Connect to an engine" (the
address, a text field, and the pairing code, a field that opens the
number pad and takes six digits, each as wide as the card, and Connect)
at the left; "On the network" and "Saved engines" (each with
Connect and Forget, two steps) at the right. A pairing code shows in the
Display role (28 px mono): in the pairing prompt and under New code in
Setup › Clients.

### 3.4 Selection of many strips

`View::selected` is the primary strip: the strip page, the effect views,
the keys and the routing view's "Why is it silent?" use it, as with one
selection. Left and Right, the strip page's previous and next, and a click
on the Meters screen select one strip alone. `View::extra` holds the other selected strips and groups.
The selection is UI state for the session and is not shared; a gang that
stays and that every client shares is a show object (§3.5).

- A click on a name tile or a column's free space selects that strip
  alone, as before.
- Ctrl-click or Cmd-click adds the strip or group, or removes it. A strip
  that joins with no primary becomes the primary; when the primary leaves,
  the first other strip takes its place. A DCA or mute group (its tile or
  its column's free space) joins only this way or by Shift-click, and is
  never the primary.
- Shift-click selects the range from the primary to the clicked strip in
  the shown order: the shown layer's columns, then the main section (in
  the routing grid, its rows). With no primary in that order, it adds the
  strip.
- Every selected tile and column has the accent ring; a selected routing
  row has an accent bar and a strong name. While more than one is
  selected, the top bar says how many in a box (`5 strips`, or `4 strips ·
  1 group`), with "Clear". Esc (§3) or Clear keeps only the primary.
- A change of layer or of spill page keeps the selection: strips that are
  not on the new layer stay selected, and the count shows them. A strip
  or group that the show loses leaves the selection.

While more than one is selected, a change on one selected column through
the shared paths goes to all of them, in one request:

- The fader (a drag, a key nudge, or a typed level; `move_fader`): each
  selected column whose fader is of the same kind moves with it. A drag
  or a key moves each by the same change in dB, and each stops at the top
  or at Off under -80 dB; a move to Off takes all to Off; a move from Off
  moves only the faders at Off. A typed level sets all to that level. A
  DCA's fader is in the gang while no mix is active; a mute group has no
  fader.
- Mute (a column's Mute, a DCA's Mute, a mute group's On, the M key;
  `press_mute`): every selected strip and group takes the new state of
  the one pressed.
- Solo on a column: every selected strip takes the new solo state on
  this screen's cue bus (the solo that the key sends, or off from a lit
  key). In the exclusive solo mode a solo that turns on goes to the
  pressed strip alone, because that mode keeps one solo. While solo in
  place is armed on that cue bus, a channel's key adds `SIP` and lights
  in the fault colour: a press mutes the other channels for the audience.
- In a mix, the send level on the fader (as above) and the send's On: each
  selected column's send in this mix. "+ Send" on one adds every missing
  send of the selection in one transaction of `AddSend` edits, at its
  bus's default tap and at Off, and sets nothing: a send that exists
  keeps its level. No fader move adds a send.
- Paste and Reset on a selected strip's name tile act on every selected
  strip in one action: one transaction and one batch of sets. A strip that
  the copy does not fit refuses the whole paste.

Nothing else gangs: pan, Pre, Remove, inserts, names and the patch act on
their own strip. Soft keys and MIDI act on their own target. The strip
page's mix column is a mixer column's lower part (§5), so its fader gangs
as a column's does.

### 3.5 Gangs

A gang links chosen controls of its channels for good, on every client,
MIDI, OSC and the control surface (architecture section 6, "Gangs"). The
engine links them: the UI sends the set of the one control that the
operator moves, and shows the other members as the engine's delta moves
them.

- "Link as gang…" in the top bar, beside the selection count, while two or
  more channels are selected: it makes a gang of the selected channels
  (`Gang n`, the first channel's colour, linking fader and mute) and opens
  its popover. It is off, with the reason on hover, when a selected
  channel is in a gang already, when the show has 16 gangs, offline, and
  for a client without full access. The selection stays as it is.
- The mark: on each member's mixer column, at the right of the input
  chips, a chip with the gang's colour as a bar at its left and its name.
  It is filled while the gang links, and outlined with the word `off`
  while the gang is suspended, so the state reads in words and shape. Its
  hover names what the gang links. A click, a tap or Enter opens the gang
  popover.
- The popover: the name (Rename), a toggle for each link (Fader, Mute,
  Pan, Sends, Processing, Input; each hover says the rule), Suspend, the members
  with Remove on each, "Add selected" (the selected channels that are in
  no gang) and "Remove gang" with a second click. Until the engine holds
  a new gang, the popover says that it waits. Every change is one
  `PutGang` transaction, and every control shows what the show holds.
- To move one member alone, the operator turns Suspend on, moves it, and
  turns Suspend off. The switch works with a pointer, a touch and the
  keyboard, and every client sees it.
- A selection of many still works as §3.4 says. A selected member's move
  sends the sets of the selected strips; the engine adds the other
  members of its gang that the request does not set.

## 4. Mixer

The layer rail at the left (96 px, so that the name bar's layer steps
under it take a finger) has a button per layer, by letter; the shown
layer is accent. At its foot: Edit, which turns on edit mode, and Size,
one switch (`12 cols`) that steps to the next of 8, 12 and 16 columns
(three finger-size targets do not fit). In edit mode the rail adds "+ New"
under the layers and "Layer…" over Edit.

- The strip picker (a click on an empty column, or in edit mode on any
  name tile) lists every channel and bus with its number, marks the current
  one, and has Clear column, Add channels… and Add bus…. With "Fill from
  here" on, a pick puts that strip on this column and the strips after it,
  in show order, on the columns after it to the end of the layer (one
  `PutLayer`); columns past the last strip stay.
- "+ New" adds a layer at the end, with the next strips that are on no
  layer.
- "Layer…" moves the shown layer up or down, adds a layer, or removes it
  (a second click confirms). A move changes the letters, as they follow
  the place.

A show with no layers shows automatic layers: the channels in order, then
the buses that are not main buses, one layer per size of strips, each
group with a dashed "Add channels" or "Add bus" column at its end. A new
size then shows the layer that holds the first strip of the old one. The
first change to a layer makes the automatic layers the show's own, in the
same transaction, so the other layers stay as they showed.

The layer's columns share the width between the rail and the main section,
so a layer never scrolls. Columns past a layer's strips are empty and
dashed. The main section stays at the right, after a divider; a layer may
also hold a main bus.

**Main section.** By default it holds every main bus, then the cue
column. The operator can set it: in edit mode a click on a main section
name tile opens its picker (`Main column 2`). It lists Mixed bus, Cue,
and every channel and bus. A pick that another column holds moves here
(the two columns swap). "Add column after" opens the same picker for a
new column after this one, up to four columns. "Remove column" removes
this one; the section keeps at least one. "Automatic" goes back to the
default. The section is show state (`Layers::main`, one `SetMainColumns`
edit), so every surface shows it. A removed strip leaves it.

A Mixed bus column shows the bus of the active mix (§4.1): its master
pan, fader and Mute. With no mix, or a channel mix, it shows the first
main bus. A strip shows once in the section: when two columns name it,
the second one does not show.

**Narrow windows** (`mixer::layout`; the name bar and the soft key bar
use the same layout, so the tiles line up). A layer column is at least
108 px wide (`mixer::MIN_COLUMN`). The breakpoints follow from the width:

1. The layer's columns fit beside the whole main section: the layout
   above (a 1600 px desktop, every layer size).
2. Else the main section folds to its first and last columns (by
   default the first main bus and the cue column); its other columns page
   after the layer's columns (a 1024 px tablet).
3. Else, when even that leaves room for fewer than two columns, nothing
   is pinned: the layer's columns, the main buses and the cue column all
   page. No window of 1024 px or more gets this step.

Columns that do not fit show page by page, as many on each page (16
columns that fit 13 show as two pages of 8). At the foot of the layer rail,
over Edit, `1–8 of 16` says which show, over the page buttons ‹ and ›
(`View::page`, UI state; it stays when the layer changes). The page
follows the selection: each time the selected strip changes (a click on a
tile, Left or Right, a surface's Select, a soft key), the page that holds
its column shows, so the column that the fader and mute keys act on is in
view (`mixer::follow_selection`). The operator can page away after. With nothing
"+ Add…" at the rail's foot holds "+ Add
bus", and "+ DCA" and "+ Mute group", which add one group each with the
next free name (`DCA 1`, `Mute 1`); no column gives it height, so the
Main and Cue faders keep their share. The cue column starts with
"Cue A" and "Cue B", a pair of switches that picks the cue bus of this
screen (UI state, one per client, Cue A at the start; the subscription
tells the engine, `Subscribe::cue_bus`): the Solo keys of every column
and of the strip page, Clear solo, the cue meter, key listen and dim on
talkback act on it, and the rest of the column shows it. Then the solo
state (`No solo`, `Solo · 2`, `No solo · SIP armed` in the warn tone,
`SIP · 2` in the fault tone while solo in place mutes channels); "Solo key
sends" over a choice of two, `PFL | AFL`, which sets what a strip's Solo
key sends (`View::solo_key`, UI state of this client as the cue bus is,
PFL at the start; not in the show, not in the protocol); Clear solo (one
`ClearSolo` request); Dim; Talk; "Monitor…" (a popover with every
other setting of the cue bus, in sections with a heading each, every
control with its name and every number with a typed entry (a click, a tap
or Enter on its reading): Levels, the dim level, −40 to 0 dB, and the PFL
trim, −24 to 0 dB, with one line on what each does; Output delay, the
unit (ms, m, ft, samples: the session's delay unit, shared with the
channel and bus delays), the delay, 0 to 680 ms, dragged or typed in that
unit, and one line with the delay in the other of ms and metres at the
air temperature; External input, the input pair, "External input level"
and "External input on"; Solo, "Arm solo in place" with what it does in
words, the solo-safe channels as switches, and "Input solo overrides bus
solo". One cue bus at a time holds solo in place: while the other one
holds it, "Arm solo in place" is disabled and the line under it says
`Cue A holds solo in place: one cue bus at a time can. Disarm it there
first.`); then the clip latch and the cue level. Clear solo, Dim, Talk and
"Monitor…" are a control (52 px) high each, one under the other, while
the level fader keeps its share of the column (40 %); else they are rows,
with Dim and Talk side by side. "One solo" (the exclusive solo mode: a
new solo clears the others; off, solos add up), Mono, "Clear clips" (it
clears every clip latch, §5a), "When no solo" and the idle source,
"Talkback…" and "Generator…" (§4.4) are at the top of the Monitor
popover. When the engine sends the cue meter, the level has the cue bus
meter beside it (left and right, after the cue level), with its clip
latch over it.

When the show has no bus, or no bus is patched to an output, a state
line over the strips says so: a warn dot and `No main bus` or `No output`,
one sentence, and the one action that fixes it ("Add main bus…" opens the
add-bus form on Main; "Open Patch" opens the Patch screen).

The add-channels form asks for the count, the width and the template; every
new channel has eight insert positions. It selects the template named
Standard when the show has one ("None" stays a choice). Each template row has Remove, then
Confirm, which removes the template and leaves the form open. "Patch inputs" (on) patches source A of
each new channel to the next input that no channel uses, in order; a
stereo channel takes the next free pair. Channels past the last free input
stay unpatched. The add-bus form starts on Main when the show has no main
bus, else on Aux. Its Format row offers the formats that the engine runs
(`Capabilities::bus_formats`): Mono, Stereo, LCR, 5.1, 7.1, 5.1.4, 7.1.4;
"Patch outputs" then takes the first free run of that many outputs, at
any start (a 5.1 main on Out 3–8 beside a stereo main on Out 1–2); the
output pickers offer every such start too. For a main bus, "Send strips to it" adds a post-fader
send from every channel, group and FX return that sends to no main bus,
and "Patch outputs" patches it to the first free outputs. Both are on, and
everything goes in one transaction. For an FX return, "Effect" offers None
or each FX kind of the reverb and delay and the modulation and pitch
families (`FxKind::family`) that the engine runs. Each has a mix
parameter (`mix_percent` in the catalogue). With an effect, the one transaction adds
the bus, named after the effect (`Reverb`, then `Reverb 2`), the effect in
its first insert at 100 % mix, and the send to each main bus. Then the new
bus is the active mix, so the next move raises a send to it. The automatic
sends to main follow the send rule of the formats: a new group or FX return
sends only to the mains that its format can feed (the same format, or a
mono or stereo main through the fold; any main from a mono or stereo bus),
and "Send strips to it" leaves out a group or FX return of another surround
format. A dim line in the form names the buses left out, before Add. The
source picker, Paste sends and a ganged send move offer no such send
either (`edits::can_send`).

A strip that a DCA, a mute group or solo in place mutes says so in its
Mute key, in the warn tint (`Muted · Band`, or `Band` where the long words
do not fit), while its own Mute is off. While its own Mute is on, the key
fills solid and the footer says `Muted · Band` beside a warn dot. The two
are apart.

A column is a card (132 px in the main section, at least 108 px on a
layer: 12 layer columns, Main and Cue fit a 1920 px window at 100 %, a
16-column layer at 85 %). The rows have gaps of 8 px. Top to bottom:

- The colour rail, then the head: the operator number in mono (`01`,
  `B1`, `M1`) and the name, in 16 px. The number gives way before the
  name is cut. A ganged channel has its gang mark at the right of the head
  (§3.5): the gang's name where the name leaves room, else `G`. Its
  target is 48 px and ends at the source row.
- The source row, one target 48 px high: the input of the active source
  at the left (`In 3`, `In 6 B` while source B plays, `No input` in warn;
  where it does not fit, `8–9`, `P3`, then the number alone, as the Patch
  matrix heads its columns), the preamp gain at the right (`+38`, `+39.6`,
  faint while the device is offline; a stereo channel reads its left
  preamp, and the hover gives both) where the input has a remote preamp,
  and a thin meter of the input tap along its foot. A tap opens the
  channel's preamp popover: the rows of the preamp part of the strip
  page's input card (§5), with the same controls and rules, under the
  title `Preamp` and the channel's name; Esc or a click outside closes
  it. A channel with no preamp opens its input picker. A bus shows its
  width (`stereo`) and the meter, and takes no tap.
- On a main bus that the show meters (§5a, Loudness), one line with the
  short-term loudness (`S -23.4`, LUFS, in mono) and, for a stereo bus, a
  correlation bar from -1 to +1 (the warn colour under 0).
- The processing block, 104 px high on every column (decision 5). On top,
  the EQ picture, 48 px: the response curve of the strip's EQ, drawn with
  the curve code of the EQ view (`fx::small`, the `lambda_dsp` response)
  over a 0 dB line, with the FX's name at the top left. The EQ is the
  first EQ or graphic EQ that is not a high and low pass filter, else the
  first filter. A tap opens the strip page on it: one tap from the mixer to
  the EQ. With no EQ the place shows a dashed "+ FX" that opens the FX
  picker at the first free position. Under it, a row of tiles, 48 px: the
  other inserts in insert order. One FX fills the row, two share it; with
  more, the second tile is `+N` (the count of the others after the first)
  and opens the strip page at the second. With none, one "+ FX" tile. A
  tile shows the FX's short name where the full name does not fit (`Comp`,
  `EQ 4`, `HP/LP`) and, for a dynamics FX that runs, its gain reduction as
  a bar in the warn colour (0 to 24 dB, from the right), from the meter
  stream as on the strip page. A tap opens the strip page on that insert.
  An FX that does not run says so in words beside a dot (`Bypassed`, or
  the short `Byp`, `Off` for disabled, `N/A` for a placeholder, `Dry`,
  `Rej`, `Lost`; the hover, and a press (§2.2), has the long word and,
  for a placeholder or a rack with no runtime, why); its name is dim or faint, its curve faint,
  and a disabled FX has a dashed outline, as a block of the strip page. A
  tile of an FX and "+ FX" are the target of an armed verb (§3.1), as the
  strip page's blocks are, and a long press (0.5 s) or a secondary click
  opens the insert menu (§5.3). They do not drag. A view client sees the
  block, off; offline a tap still opens the strip page, and "+ FX" does
  nothing.
- Mute and Solo, a control (52 px) high each and as wide as the column,
  one under the other. Mute fills solid in the warn colour while the
  strip's own Mute is on; a mute of a group or of solo in place is the warn
  tint with its words (above). Solo acts on this client's cue bus. Off it
  reads `Solo` and sends what the Cue column's switch sets (PFL or AFL).
  Lit (info) it reads the solo that is on, `PFL` or `AFL`, so a strip
  soloed the other way is still clear, and a tap clears that solo. While
  solo in place is armed on the cue bus, a channel's key reads `Solo SIP`,
  `PFL SIP` or `AFL SIP` and lights in the fault colour: a press mutes the
  other channels for the audience. A strip cannot hold PFL on one cue bus
  and AFL on another from this key at once; the strip page's mix column
  has the same key.
- Pan, a row (48 px, a 16 × 28 thumb), while the fader keeps 40 % of the
  column with it; the pan is on the strip page too.
- The fader with its post-fader meter (in a mix, a send fader meters the
  strip at the send's tap: pre-fader or post-fader; into a bus that takes
  it before the inserts, the meter says "Meter: after the inserts") and
  scales (the fader scale signs gain above unity, `+10`, so it never reads
  like the `10` under 0). It takes every pixel that the rows above leave:
  360 px of travel at 1920 × 1080 at 100 % with one banner, 422 px with
  none.
- The footer: the level at the right (a tap types one, §3.3), and at the
  left the first of `Rejected`, the clip latch (`Clip` beside a fault dot;
  a click clears that strip, §5a), the group that mutes the strip while
  its own Mute is on too, the automix mark, and `fader`.

Every selected strip has the accent ring (§3.4). The keyboard's fader and
mute keys act on the primary, and on the other selected strips with it;
Left and Right select one strip, as a click does. A click on the card's
free space selects it; a double-click opens it. A column narrower than
96 px (no supported window has one) keeps three fader marks (`+10`, `0`,
`20`) by the track, leaves out the meter scale and the pan reading, and
shortens "No input" to "None".

A DCA spill, a group mix and layer edit mode use the same column: a
spilled member is a strip column; in a group mix the Member switch takes
the place of pan and fader under Mute and Solo; in edit mode the name
tiles pick the columns. In a mix (§4.1) the source row and the
processing block fold, so the send's On, its tap and its pan keep the
room over the fader (250 px of travel at least, also into an LCR bus with
every warning on).

The FX picker lists the kinds that the engine runs by family, in two
columns, each family under its name: EQ, Graphic EQ, Dynamics,
Multiband, Reverb and delay, Modulation and pitch, Tone and colour,
Plug-in. At its foot, "From library…" opens the FX presets (§5.2).

### 4.1 Mix mode

As the Mix key of a console: Mix on a bus puts the sends to that bus on the
faders; Mix on a channel puts that channel's sends on the bus faders. Mix
is on the name tiles (the `Mix` button) and on the strip page of a bus. One mix is active at a time. It is UI state
(`View::mix`), not show state. Mix on the active mix, "End mix" in the top
bar, or Esc with no overlay open and nothing armed (no two-step action, no
verb) ends it. A change of
layer or screen keeps it; the removal of its strip ends it. Turning a mix on
shows the mixer.

The top bar names the active mix in a box of its strip's colour:
`Mix · Mon`, then "End mix". The hover says what the faders now set.

While bus B is the active mix, each column of the mixer (layer and main
section) has one of three roles:

- B's own column keeps its master pan, fader and Mute, and its Mix is lit.
- A strip that can send to B (every channel, and a bus that B does not
  feed) shows its send to B in place of its own pan and fader, in a frame
  of B's colour: On and Pre, the
  send pan when B is stereo or LCR (LCR adds its centre share), the
  surround controls when B is a surround bus (below, §5), and the send
  level on the fader, with its
  thumb in B's colour. The footer says `send`. The strip's own meter,
  head, Mute and Solo stay and act on the strip; the source row and the
  processing block fold.
- A bus that B feeds, through any chain of sends, cannot send to B: a send
  back would make a loop. Its column is dim, has no pan and no fader, and
  says `No send`; the hover says why.

A strip with no send to B shows "+ Send" in the place of On, its other
send controls off, and the fader as an outline at the bottom that takes
no drag, no number pad and no Default, by mouse or by touch; its hover
says "Press + Send first", and the footer says `no send`.
"+ Send" adds the send (`AddSend`, at B's preset tap, at Off) in one
transaction; a brush on the fader while scrolling adds nothing. While
that request waits (the mirror counts a transaction as in flight until
its delta comes, and a lost link ends it), the control reads "Adding…"
and is off, and the fader and its reading stay inert until the show that
the engine sent holds the send. The client keeps nothing of the add: a
refusal shows as any rejected transaction does.

While channel C is the active mix, each bus column shows C's send to that
bus, with the same controls and rules; C keeps its own fader, and the other
channel columns are dim.

In the name bar, the active mix's tile has a 2 px ring in its colour and a
lit `Mix` button. While a mix is active, the other tiles show their send
in place of the level meter: the level (or `Send off`) after a `Pre`
(info) or `Post` chip where both fit beside the Mix button (the level comes
first; the column shows the tap), or `No send` in dim. A strip that cannot send shows
nothing there.

A narrow column (under 96 px) keeps On and Pre, on a row each, and leaves
out the `send` word. A column has no Remove: remove a send in the strip
page's mix column or mix picker, or on the bus page. A tile under 108 px leaves out its `Mix`
button.

### 4.2 DCA and mute groups

A DCA group and a mute group are columns of their own kind. They can sit
on any layer column (the column picker lists them under Groups, with Add
DCA and Add mute group, which add the group on that column in one
transaction), and the automatic layers show them after the buses when the
show has any, without an Add column. Their numbers are `D1` on for DCAs
and `MG1` on for mute groups.

- A DCA column: the colour rail, the head (`D1` and the name), `DCA` and
  the member count, Mute (a control high, as a strip's), Mix and Spill
  (§4.3) on one row, Settings…, and the fader with `fader` and the level.
  It has no meter.
- A mute group column: the warn rail, the head (`MG1` and the name),
  `Mute group` and the member count, one large On switch, Mix and
  Settings….
- Settings… opens the group's settings: Rename, the colour (a DCA), and
  Remove, then Confirm remove. The members stay.
- Ctrl-click, Cmd-click or Shift-click on a group column's free space or
  its tile adds it to the selection (§3.4): its Mute (or On) and a DCA's
  fader then gang with the selected strips.
- The name tile of a group has its number, name and colour, a `Mix` button,
  and on the lower line the DCA level and `M` while muted, or `Mute group`
  and `On`. A double-click opens its settings.

Mix on a group makes it the active group mix (`View::group_mix`, UI state;
it ends a bus or channel mix, and the other way round). The top bar shows
`Mix · Drums` in the group's colour, then "End mix"; Esc ends it too.
While it is active, every strip column shows one switch in place of its
pan and fader: `Member`, lit while the strip is in the group. A click adds
the strip or removes it, one `SetMember` edit each. There is no fader.

The Scenes screen's scope grid has a Groups column. The groups belong to
no strip, so only its "Every strip" row has a mark there.

### 4.3 DCA spill

Spill on a DCA's column, or a Spill soft key, shows the DCA's members on
the mixer and the name bar in place of the shown layer: in show order
(channels, then buses), the layer size of them per page. Page Up and Page
Down, and the layer cell, step the pages. Empty columns of a spill are
dashed and inert. The top bar says `Spill · Drums` in the DCA's colour,
then "End spill". Esc ends it (after the verb, before the mix, §3), as do
End spill, Spill again, a layer button of the rail (which then shows), and
Edit. The layer that showed before comes back. A spill is UI state
(`View::spill`), not show state; it ends when its DCA is removed. Mix
mode works on the spilled columns as on a layer.

### 4.4 Generator and talkback

Talk on the cue column: a press turns talkback on. A press held for half
a second or more is momentary: the release turns talkback off. A shorter
press (a tap or a click) latches it, and Talk reads "Talk (latched)"; a
press on a latched Talk releases it. No modifier key is needed, so it
works the same by touch. Lit, it fills with the warn tint. It is
disabled until talkback has an input and a bus ("Talkback…" says how).
The engine turns talkback off when the client that turned it on goes, so
a lost link never leaves it open.

"Talkback…" opens a popover: the input (every backend input with its name
where the backend gives one, and None), the level (−inf to +10 dB), the
destination buses as switches (one `SetSignalBus` edit each) and "Dim cue
bus while talking" (on by default).

"Generator…" opens a popover: the kind (Sine, White noise, Pink noise),
the frequency (a slider with a typed value, and the presets 100 Hz,
440 Hz, 1 kHz and 10 kHz; it acts on the sine), the level (−60 to −18
dBFS: the peak of the sine, the RMS of the noise), the destination buses
as switches, and On. On is one click, and it waits for a bus.

While the generator is on, the top bar of every screen says so in the
warn colour beside a warn dot, with its kind and level in words
(`Generator on · Sine 1.00 kHz · -20 dBFS`), then "Turn off". While
talkback is on, held or latched, it says `Talkback on`, then "Turn off".
While solo in place is armed on a cue bus it says so, `Cue A: solo in
place armed` in the warn colour, and while it mutes channels `Cue A: solo
in place · 5 channels muted` in the fault colour, then "Disarm", for each
cue bus and whatever cue bus this screen uses. A test tone is never on,
and the mix is never muted for a solo, without a word on the screen. As for every top

bar action, a click outside an open popover first closes it.

### 4.5 Automix

The automixer (`spec/dsp/automix.md`) keeps a group of microphones at the
level of one open microphone. Its view is the Automix popover
(`screens/automix.rs`, 25 November 2026; NOM, chair and the monitor
switch 26 November 2026), top to bottom, the show-time controls first:

- The title `Automix` and how many members are open (`2 open of 5`); a tab
  per group by name and "+ New group" (`Automix 1` on; at most 4 groups).
  A new group shows `Adding Automix 2…` (warn dot) until the engine's
  answer; a refusal shows the first group again, with the notice. With no
  group, one line says what a group does.
- The group switch, across the popover: `Automix on` (accent), or `Automix
  off · all at unity` (warn). One touch takes the whole group out, the way
  out of trouble; a second puts it back.
- The members as columns, 96 px each, in the group's order, side by side in
  a row that scrolls sideways with its scroll bar always in view (the
  popover is wide enough for six): the channel name; the state beside a dot:
  `Open` (success dot) or `Closed` (faint dot) as the engine's meter says
  (NOM: its gate; gain sharing: a gain of −10 dB or more), or why it
  passes at unity (`Group off` and `Muted` in warn, `Bypassed`, `Not
  running`); the gain meter, a bar that fills down from 0 to 24 dB of
  reduction in the warn colour, with its scale and the reduction in words
  (`-6.0 dB`); `Weight +0.0` and its slider (−12 to +12 dB; a click or
  Enter types a value; in gain sharing the weight is the chair's priority:
  +12 dB takes 80 % of the gain); in NOM `Chair` (an info toggle: while the
  chair is open, the others close); In or Bypass; then, 16 px apart,
  Remove and then Confirm (two steps, one edit).
- "+ Add channel" opens the list of the channels that are not in the
  group; a channel in another group says `in Panel`, and a click moves it
  (one `SetAutomixMember`). A channel that waits for the engine says
  `Adding…` and takes no second click.
- When the engine does not run the automixer, a warn line says so: every
  member passes at unity.
- The mode as two tabs, `Gain sharing` and `NOM` (one `SetAutomixSetup`),
  and the switch `Automix the monitor sends too` (off by default: monitor
  sends, PFL and pre-fader direct outputs take the signal before the
  automix, so monitors do not pump). While a change waits for the engine,
  `Changing…` shows and both are disabled. In NOM, `Threshold -6.0 dB` and
  `NOM step +3.0 dB` with their sliders.
- At the foot, Rename (in place, Enter or Done) and Remove group, then
  Confirm remove.

Every control is a finger target: the toggles, tabs, actions, sliders
and list rows are 48 px high or more.

A member's mixer column says so on the line over its fader, where a group
mute would say `Muted · Band` (that state comes first: a muted member is
out of the group anyway), never cut: a shape and, where the column has room,
`Auto · Open`, `Auto · -15.0 dB` for a member that is closed, or `Auto ·`
and why it passes at unity; in a narrower column the shape and `AM`; in
the narrowest the shape alone. The shape reads without colour: a filled
dot while open, a ring while closed, a bar while it passes at unity. The
hover gives the words. A click on it, a tap or Enter opens the Automix popover at
its group. A channel's strip settings have an Automix row: one switch per
group, lit while the channel is a member (a click adds or removes it, one
edit), and "Automix…", which opens the popover. Every switch and reading
follows the show and the engine's meters, not the click; a view-only
client sees them disabled.

## 5. Strip page

The header: the colour, the number, the name, chips for width and input
(and `Rejected`), then at the right previous, next (both keep the
selected insert position, §5.3),
"Library…" (the strip library, §5.2; left out under 600 px, where Strip
settings holds it) and "Strip settings…". The name and the chips take the
room that the actions leave: a chip that does not fit whole is left out. A click on the name edits it in place: Enter renames
the strip, Esc or a click elsewhere cancels. The settings popover holds the
name, the colour, Move left and right, Width, "Save inserts as template…"
(a channel), the Automix row (a channel, §4.5), "Library…" and "Save
strip as preset…" (§5.2), "Name strips…" and Remove.

- Width has Mono and Stereo, the current one marked. A click on the other
  asks first: one line says that the strip's processing starts again and
  how each patch changes (`Its processing starts again. In 1 becomes In
  1–2, Out 3 becomes Out 3–4.`), then "Confirm stereo" (or "Confirm mono")
  sends `SetWidth` and Cancel or Esc disarms. The strip keeps its ID, its
  values, its sends and its places in scenes and layers. A refusal (the
  patch, bus inputs, the DSP budget) shows as usual, with its reason. The
  width chip in the header follows.

- "Save inserts as template…" asks for a name (the strip's at first) and
  saves each insert's kind, values and bypass by position as a new
  template. A template holds built-in effects only, so plug-ins are left
  out, and the form says so.
- "Name strips…" asks for a prefix, a first number and a count, shows the
  names it gives (`Names them Tom 1 to Tom 4.`), and names this strip and
  the next strips of its kind in show order in one transaction.

Under the header, the reasons of a rejection that names the strip.

The input card of a channel starts with its preamp part
(`screens/preamp.rs`; architecture
§8.10). It shows the remote preamp of the input of the active source (A
or B, the one in use; a stereo channel, the preamp of each side when the
two sides have different preamps, `Preamp L` and `Preamp R`): the host report
says which inputs each known target feeds, a driver preamp's link names
them too, and the show holds at most one preamp per target. With none
there is no preamp part: the channel has only its digital trim. A driver preamp that the host does not
report stays in the show and reads why, in warn, after its name
(`ah-dt · 1234 · In 3`, or with the driver's title once the driver is
installed): "Driver ah-dt is not installed", "Driver ah-dt is off" (also
when its package changed), "Driver ah-dt cannot run here", "Driver ah-dt
is starting", "Driver ah-dt has stopped", or, while it runs, "Driver ah-dt
does not find 1234" (the device ID: the show holds no device name). Under
it the show's values in words, faint (`gain 40.0 dB, pad out, 48 V off`),
and a note that the show keeps the preamp. A driver that runs and whose
offer for the input the host refuses reads "Driver ah-dt sends an offer
that is not valid for this input". Else a
title row (`Preamp`, the target's name, `Offline` in warn or `Read-only`
in dim, and `Shared: this input feeds 2 channels` when more than one
channel uses the input), then the rows Gain, Input (`Pad`, which reads
`Pad in` while it is in, and 48V) and HPF (`On` or `Off`, then the
frequency while it is on). The channel's trim comes once, after the
preamps.

Gain and the high-pass frequency are stepped controls: −, a track, + and
the reading. The track spans the device's gain values (or the offered
high-pass range, on a log scale, through 20, 30, 40, 50, 60, 80, 100,
120, 150, 200, 250, 300 and 400 Hz and the ends of the range), and every
value that it gives is one that the device offers. A drag starts only on
the track and is relative, as a fader is: a press or a tap does not move
the value, and a drag across the whole track goes from the lowest value
to the highest (with Shift, a tenth of that). While it drags, a large
reading over the track shows the value that goes to the device, and
under it the device's value now. The drag sends at most one `SetPreamp`
in 100 ms, and the last value on release: the host sends each value to
the device and waits for its confirmation, and a driver replaces a value
that waits with a newer one, so a drag does not flood a driver. − and +
step one device value; with the track focused (Tab), the arrow keys do
the same, and the mixer's arrow keys do not act. A double-click on the
reading types a value (§3.3: `32`, Enter), which goes to the device's
nearest value. The thumb is the show's value; the reading is the
device's, and while the two differ a warn mark on the track shows the
device's value. A disabled control says why on hover: "Not connected to
the engine", "The device does not answer" or "Another controller sets
this preamp". The values are the device's true values from
the host report; a device may clamp what the show holds, and a gain that is
not one of the offered steps shows as the box reports it (`40.3 dB`).

A stereo channel with two preamps has `Linked` on its first title row, on
by default (UI state for the session; the show has no link); a click
turns it to `Link`, off. While linked, a change to one preamp moves the
other in the same transaction: the gain by the same change, to the other
preamp's nearest value (a pair that differs keeps its difference), Pad
and HPF to the same value. 48V acts on a press held for 1 s, and the
button fills as the press goes on; a shorter press shows "Hold for 1 s"
beside it for 3 s. The held press of 48V sends one phantom edit
for each preamp, each as a transaction of its own. A preamp that the
operator cannot change does not follow. A
driver target's name is the driver's title, then the host's name of the
target (`Allen & Heath DT · DT168 · Input 3`). 48V needs a
press held for one second: the button fills from the left as the press
goes on, and only then sends; a click alone does nothing, and a key never
holds it. The press counts only while the pointer stays on the button: a
drag off it, or a touch that slides off, cancels the press and its
progress until the release. The held press sends one phantom edit as a
transaction of its own, the only change that makes the host switch
phantom power. While the device's phantom power differs from the show's
(the host report's `phantom_differs`: after a show load, a recall or an
ownership change, the host switched nothing), a row in warn reads
`48 V differs: show on, device off. Hold 48V to apply the show's value.`
(or the reverse), with "Keep the device's 48 V", which sets the show to
the device's value and switches nothing; the held press then applies the
show's value instead of turning it over. Values that the device has not
confirmed read in a warn note, `Not confirmed by the device: gain
45.6 dB. The host sends it again.` When this
engine is not the owner, every control is off and a dim note says
"Another controller sets this preamp. Use the channel's trim here.";
when the device does not answer, `Offline`, the show's values in the
faint token, and a note that the show keeps them. Each change is one
`SetPreamp` edit, one for each linked preamp.

Under the header, after the processing screens of the A&H Avantis and
SQ: the blocks that follow the signal, the open card, and the mix column
at the right (150 px; 112 px under a 1200 px page), which keeps the whole
height. On a page 900 px high or more the blocks are one row across the
top and the card is under them, with a caret up at its block (Avantis).
On a shorter page an effect editor needs the height: the blocks stand in
a column at the left (112 px) and the card is beside them, with a caret
left at its block (SQ, which keeps the channel overview beside a
block's page). The flow follows the page height alone, so opening or
closing a card never moves the blocks under the pointer.

**Blocks.** The blocks follow the signal, with no labels: the input
block, then the eight insert blocks. In the row each is 80 px high and
72 to 180 px wide; where a block would be narrower than 72 px they take
two rows (the input and inserts 1–4, then 5–8). In the column an empty
position is a thin row (48 px), and the blocks with an FX share the
height that is left, 112 px at most and 100 px at least; a block under
100 px is compact: two
rows, and the input block shows its first two rows over its meter. The input block of a channel shows the
preamp gain (`Gain 38.0 dB`) where its input has a remote preamp, else
its source (`Source In 3`), then trim and polarity, over a thin meter of
its input level; of a bus, its preset, inputs and the count of sources.
An empty position is a dashed block with `Insert 6`, and "+ Add FX" in
the first one. A block shows, under `Insert 2` and the state dot, the
small curve of an EQ, graphic EQ or dynamics FX that is Ready (else its
name), and a last row of the name and the reading (`GR 3.2`) or the
state word. An insert block with an FX has the IN button, the insert
menu and the drag (§5.3).

**Card.** The selected block opens its card, with a caret on the card's
top edge that points up at the block. `View::insert` selects the block:
`None` is the input card. A second click on the open insert's block, or
a click on the input block, shows the input card (the second click of a
double-click does not). The title row of an insert card: the FX's name,
`Insert 5 · Ch 1` in the dim token, then the FX's own actions (§5.1),
and the state (dot and word) at the right; the row wraps where the card
is narrow. A hairline is under it. The
input popout of a channel has framed zones in signal order: in one row
when the card has room for three 260 px zones and the meters (each zone
at most 440 px wide); with room for two, the preamp model zone goes
under the row, as wide as two zones; else stacked: **Preamp** (the preamp part above, or
"No remote preamp: this input has digital trim only.", then the source
A or B); **Input** (trim and alignment delay as sliders, each with its
reading, which a tap types; then polarity, `Ø Invert` or `Ø L` and `Ø R`, lit in info,
and the delay unit); **Preamp model** (`spec/dsp/preamp_model.md`: the
model, `Off | Dual-stage valve | Tube stage | Transformer`; Off says
"Off: no colour stage and no latency. A model adds 15 frames."; with a
model, In (lit in the accent), then the choices and switches that the
model reads (Stage one, Stage two and Hi drive; or Voice), then its
values as knobs, each resetting to its default: Drive, Bias, HF and
Output; or Drive and Output; or Drive, HF and Output. Every control
sets `ParamRef::Preamp`; a change to or from Off makes a new plan and
the strip fades); and **Meters** (the input level and the level before
the fader, where the row has room for a fourth zone). A stereo channel also has its stereo mode (L/R, R/L, Mono,
L/L, R/R, M/S, one lit, under its label) and its width (0 to 100 %) in
the Input zone, after the delay unit. A mono channel shows neither. The direct outputs
and the object follow under the zones. The
alignment scale ends at the engine's largest channel delay
(`Capabilities::max_channel_delay_ms`: 340 ms on the PC engine, 10 ms on
an engine that does not state one); before the capabilities arrive, at
the show model's 340 ms. The
input popout of a bus has its input connections (32, 64, 128 or 256, as
the engine offers; a pick sends `SetBusProfile`, and a refusal shows as
usual), then its trim, its Format (the formats that the engine runs; a
pick sends `SetBusFormat`, a new plan, so it fades the bus and can be
refused), on a surround bus its channel meters (one narrow bar per
channel with its label under it: `L R C LFE Ls Rs` and so on), its
polarity (Invert, or Invert L and R on a stereo bus), the delay
unit and the delay (0 to 680 ms). "Pre-fader sends" picks After inserts
or Before inserts: a pick sends `SetPreFaderPoint` (a new plan, so it can
be refused). A stereo or surround bus has "Post-fader sends: Follow
pan", a parameter.
Then Mix (the bus becomes the active mix and the
mixer shows), "+ Add source" (a picker of the strips that can send to the
bus and do not; a click adds the send at the bus's preset tap), and its
sources: each strip that sends to it, with On, Pre fader, Remove (two
steps), the level, the pan when the bus is stereo or LCR, and the
surround controls. A click on a source's name selects that strip.

**Surround sends** (`screens/surround.rs`). A send to an LCR bus adds
"Centre share" (0 to 100 %) under its pan. A send to a surround bus has a
position pad: the loudspeakers of the format from above (the front at the
top, the ear layer on the outer ring, the height layer inside it), the
source as a dot, and its reading `30°, up 0°`; a click or a drag sets the
azimuth by the angle and the elevation by the distance in. Under it:
Divergence, Centre share, Spread (a stereo source) and LFE (a format with
LFE; off by default). With follow pan on a post-fader send from a channel,
a dim line says the send follows the channel, and the controls set the
channel's position; otherwise the send's own.

**Object** (`screens/object.rs`), on a channel, at the foot of its input
card: the channel's direct outputs (`Direct out, post-fader: Out
7`; with none, a dim line points to the Patch screen), then, when the show
has renderers, a row of toggles, None and each renderer by name, one lit;
a pick sends `SetChannelObject` with the first object number that no
channel of that renderer uses. With an object: "Object number" (a number
field; a number that another channel uses reads `Object 3 is Vox.` in
warn and sends nothing), the position pad of the surround sends (the same
pad; its loudspeakers are those of the first surround bus that the channel
feeds, else the stereo pair, as a guide only) and Distance (0 to 1). With
no renderer, a dim line points to Setup. The pad and Distance send
parameter sets.

"Delay unit" picks ms, m, ft or samples (one lit) for the channel alignment
and the bus delay: one choice for both, in `View::delay`. The show always
holds ms. Metres and feet are the distance that sound travels in the
delay, at c = 331.3 + 0.606·T m/s; with m or ft, "Air temperature" (-20 to
50 °C, whole degrees, 20 °C at first) follows the pick. Samples are whole
samples at the show's rate, rounded as the engine rounds. The readings of
the sliders and of the input block use the unit (`34.3 m`, `113 ft`,
`4800 samples` for 100 ms at 48 kHz and 20 °C), and a typed value is read
in it. The UI keeps no settings between runs, so the unit and the
temperature are session state: a new run starts at ms and 20 °C. An insert
popout has the FX state and the effect view of the FX (§5.1). An
empty insert's popout offers Add FX. A plug-in insert's tile, block and
popout title show the plug-in's name, not "Plug-in"; a long name ends in
an ellipsis. A plug-in's card title has no row of facts under it: the
name's hover text and accessible description give vendor, version and
platform and where its rack runs (`FabFilter 4.0.1.0 · Native. Runs on the
engine's machine.`, and for the VM, that its window opens on the VM screen
in Setup); while the rack has counted misses, faults, fallbacks or
replacements, a small warning mark `!` stands before the state, with the
counts as its hover text and description (`1 misses · 1 replacements`).
The rack's warnings stay on the page: a rack that does not run, and one
that starts, recovers or plays its fallback. A plug-in's page
(`screens/plugin.rs`) has, in order:

- when the engine shows editors on its screen (`EditorMode::Screen`: a
  macOS engine whose window stream did not start) and the plug-in has one, "Open editor" (the primary button of the
  page); while the window is open, "Show editor" (to the front) and "Close
  editor" beside it; a failed open's reason in the warning token; when the
  UI is not the engine's own (`EngineLink::is_local` is false), one dim
  line: "The window opens on the engine's screen." A double-click on a
  plug-in's insert tile or block opens the window too. With no editor,
  there is no button: the page is the way to work. When the engine streams
  editors, the page is the streamed editor page below instead;
- its latency reserve as a number field with Apply, then "Confirm:
  recompiles" (a new reserve recompiles the show), and under it one line:
  the latency that the rack's plug-ins report and the latency that the rack
  declares (one block and the reserves), in frames and ms, in the warning
  token with a note when the report is above the reserve; and one line for
  the rack's time for a block as a part of its window, from the host
  report: "Rack time 212 µs of 300 µs, 70 % · peak 251 µs, 83 %" (the 99th
  percentile and the largest time of the last second). The lane gives one
  time for the whole rack, so a rack of more plug-ins says "Rack time (all
  3 plug-ins)"; there is no split per plug-in. Before the first time:
  "Rack time: no block time yet · window 300 µs". In the warning token
  with a note when the peak is above 70 % of the window. Then the
  plug-in's stored costs (`RackReport::costs`): "Imported cost 300 µs:
  admission counts it" (dim; in the warning token with "from another
  machine" for a forced import) and "Learned cost 450 µs: advisory,
  admission does not count it" (dim). A warning note when the learned
  cost is above the imported one ("This machine measured 450 µs, more
  than the imported 300 µs. Run plugins check here and import its
  report."), and when the rack needs more than its window with a learned
  cost ("Measured 450 µs of a 600 µs window: with the floor and the 25 %
  margin the rack needs 663 µs, so it may miss. Use a larger block or
  fewer plug-ins in this rack."). For a plug-in with no stored cost and no
  imported one (`RackReport::unmeasured`), one dim line: "CPU cost not
  measured: admission does not count this plug-in's time". No other
  screen shows rack times;
- "Store state in show": the engine keeps a plug-in's state in the show
  only when a client asks (`PluginRequest::State`; it commits
  `SetPluginState` when the state changed), and when the plug-in's window
  closes;
- one row per parameter: the name at the left and, at the right, the
  plug-in's own text with the unit (`3.5 dB`, `4:1`, `On`), else the
  normalized value. A continuous parameter is a slider; a stepped or list
  parameter a slider that snaps to its steps; a 1-step parameter a toggle
  that reads the plug-in's text; a read-only parameter its reading and a
  thin bar, not a control. Hidden parameters have no row. The plug-in's
  own bypass parameter has no row either: the page's Bypass (the header
  row, the worker's bypass of the slot, with the latency kept) is the one
  bypass. When the plug-in's own bypass is on, a warning note says so, with
  "Turn off".

**Streamed editor** (`EditorMode::Stream`, Linux and macOS;
`screens/plugin/editor.rs`). On macOS the plug-in's window stays off the
engine's desktop while it streams.
The card has no tabs and no editor buttons: it shows the plug-in's
editor. When the card opens on a plug-in whose editor is closed (or whose
last open failed), it asks the engine to open it (`PluginRequest::
OpenEditor`), once for each opening of the card. When the card closes or
shows another insert, it closes the editor that this client opened or
holds (`CloseEditor`); an editor that another client took over stays open.
Leaving the page keeps the card, so the editor stays open; the next
opening of the same card does not open it again. The insert menu's
"Parameters" (§5.3) shows the page above (reserve, latency, Store state,
the rows) in place of the editor, under "Show the editor", which goes
back. The card:

- *Open*: the plug-in's own window, docked and centred in the card. One
  window pixel is `floor(pixels per point)` screen pixels, at least 1, so
  the picture stays sharp: at 1:1 on a normal display, at 2:1 on a 2× one
  (nearest filtering). A card that is too narrow or too short for that
  scales it down (linear filtering) to the card's width and to the height
  under the title row, never up past that:
  the picture is never cut and the card does not scroll. Pop-ups (menus,
  drop-downs) draw over it at their place, at the same scale, and may reach
  past it. While another client holds
  the editor, a dim line over the picture says so, with "Take over"; the
  picture takes no input. Only a picture says who holds it, so without one
  there is no "Take over".
- *Open, no picture yet*: "Waiting for the editor's picture…". After 5 s without a picture, the warning token says "The engine
  sent no picture of the editor in 5 s. Close this insert and open it
  again; meanwhile, its parameters are here.", then the parameter rows.
- *Opening*: "Opening the plug-in's window…"; *Closed* (another client
  closed it, or the engine did not open it): one dim line and "Open
  editor"; *Failed*: the reason in the warning token, "Open editor", then
  the parameter rows. A window that was open when the plug-in's worker was
  replaced is *Failed*: "The plug-in's worker was replaced, and its window
  closed with it. Open it again."
- *On the engine's screen* (`EditorState::OnScreen`, macOS): the stream
  got only a blank picture of the editor, so it is open on the engine's
  screen. The warning token says so ("The engine got only a blank picture
  of this editor, so it cannot send it here. It is open on the engine's
  screen."), then "Show editor" (to the front there) and the parameter
  rows. "Close editor" is in the insert menu, and closing the card closes
  it.
- Input, while this client holds the editor: the pointer and the wheel go
  to the plug-in while the pointer is over the picture or a pop-up (or a
  drag that started there goes on, also outside); the wheel then does not
  scroll the page. A click on the picture gives it the keys: keys and
  typed text go to the plug-in (Tab and the arrows too), Lambda's own
  shortcuts do not fire, and Esc only takes the keys back, as a click
  elsewhere does. Shift, Ctrl and Alt follow. Touch works as a pointer.
- Leaving the page, or "Parameters", stops the picture; the window stays
  open.

When the engine could not read some values of the running plug-in
(`PluginLive::unread`), a warn line on the plug-in page says so: "3 values
of Comp could not be read; a scene will not store them."

**Mix column** (`editor::mix_column`). It always shows, with the input
card and with an insert card, and holds the strip's part in the mix that
is being mixed (`View::mix`, §4.1), and nothing about other buses. It is
the lower part of the strip's mixer column (`strip::mix_part`), with
the same rules, at 150 px: Mute and Solo, then, as the strip's role
in the mix is:

- no mix, or the strip is the mix bus: its own pan, the fader with its
  meter and the `fader` footer;
- a bus that the strip can send to: its send to that bus in the bus's
  colour (On, Pre | Post, Remove in two steps, the send pan into a stereo
  or LCR bus, the LCR centre share or the surround position pad, the send
  level on the fader, the `send` footer); with no send, "+ Send" adds one
  at Off, and the fader is an inert outline;
- a bus that feeds the strip (a send would make a loop), or another
  channel's mix: `No send`, dim.

The column does not fold as the mixer's columns do in a short window. A
group mix shows the Member switch. Its head is a picker that names the
mix ("Own fader", or `Mix · Drums wedge`) in the mix's colour line at the
card's top. A click opens the mix picker (`Overlay::MixPicker`): "Own
fader" (no mix), then every bus with what this strip sends to it
(`Send`, `Send off`, `No send`, or why it cannot send), the current one
marked. A pick sets `View::mix` (a group mix ends) and stays on the strip
page; the mixer and the top bar follow. While a bus that the strip sends
to is the mix, "Remove send to Drums wedge", then "Confirm remove",
removes that send. A strip that is a bus works the same: its own fader
when it is the mix or no mix is on, its send to the mix bus when it can
send to it, `No send` when the mix bus feeds it.

**Pinned column** (`editor::pinned_column`). On a page 1440 px wide or
wider, the first strip of the mixer's main section (`mixer::pinned`, §4.1)
that is not this strip shows in a second column at the right of the mix
column: its number and name (`M1 Main`), then its lower part
(`strip::mix_part`) as the mixer's main section draws it. A narrower page
does not show it: the card keeps the room.

The channel's direct outputs and its object (renderer, number, position,
distance; `screens/object.rs`) are at the foot of its input card.

### 5.1 Effect views

The code is in `screens/fx.rs` and `screens/fx/`. The insert popout shows
one view for each family of FX kinds. `FxKind::family` in `lambda-dsp` is
the one source of the families; the FX picker and the add-bus form use it
too.

| Family | Kinds | View |
| --- | --- | --- |
| EQ | EQ band, HP/LP filter, 4-band EQ, 8-band EQ, 12-band EQ, console EQ, dynamic EQ | Response with a node and a fill per band, analyser; a block per band under it (the console EQ: its face; the 12-band EQ on a tablet: a bank of bands at a time) |
| Graphic EQ | Graphic EQ | Fader bank over the response, analyser; Flat and the Curve choice over it; an Output block |
| Dynamics | Compressor, gate, expander, dual-threshold expander, de-esser, character compressor, transient shaper, limiter | Transfer curve and the history strip on top, blocks under; the character compressor has one face per model with its curve and history under or beside it; the transient shaper has its hit display |
| Multiband | Multiband compressor | Band map and the selected band's transfer curve; a block per band under them |
| Reverb and delay | Reverb, gated reverb, delay | The decay or the repeats over time on top, blocks under |
| Modulation and pitch | Chorus, flanger, phaser, pitch shifter, Rotary 122, Vocal Tuner, Harmoniser | The LFO's period, the voices' intervals, the rotors, the live pitch or the harmony voices on top, blocks under |
| Tone and colour | Valve Preamp, Sub Synth, Amp + Cab | The Valve Preamp and the Amp + Cab: a face, with the history strip under or beside it; the Sub Synth: its band map on top, blocks under |
| Plug-in | Plug-in | The plug-in page (§5) |

The layout is a console's processing screen (after the A&H SQ, Avantis
and dLive PEQ, dynamics and Dyn8 screens), the same for every built-in
view (`screens/fx.rs`, `frame`): the display on top (a graph, a curve and
its history, or a display drawn from the values), the meter column at
its right, and under them one **block** per band or section, all in
view at once; there is no band choice. The display is the editor. Each
view gives its display all the height that its blocks leave (no upper
cap, so a large window has a large graph), and sets
by a drag on the graph what the graph shows: an EQ band's frequency and
gain, a threshold, a crossover. The controls are small and sit close to
what they change. No view of an EQ, a dynamics kind or a small effect
scrolls at 1280 × 800 or on a 1024 × 768 tablet (on a
channel with a remote preamp, whose rows stand over the blocks, the tablet
view can scroll); the 8-band EQ's eight blocks take one dense row there,
and the 12-band EQ's blocks show a bank of six.

Every view's actions are in the card's title row (§5), after the name:
Bypass, Disable (one `SetFxDisabled` transaction), Library (the presets
of the kind, §5.2) and Remove (two steps); a kind that takes a side-chain
key adds its Key source and Listen (below), one unit that wraps whole;
the Delay adds `Tap` (below, **Displays from the values**, Delay).
The insert's menu also has `Library…` and `Remove`. Under that row, the view of a disabled
built-in FX says `Disabled: it uses no DSP and adds no latency.` with
Enable; a refusal shows on the banner. A plug-in's card and a
placeholder have the same row; Library needs the link and a kind that the
engine runs. A plug-in's row also has its meters, compact: `In`, `GR`
for a kind that reports it, and `Out`, each a 56 px bar with its reading
(`-12.0`) and its whole name on hover. Then its page (§5).

**Meters.** At the right of the display in every view (of the face and
its live part for the character compressor), a meter column: `In` and
`Out` (the peaks before and after the insert, one bar per channel), and
`GR` (the gain reduction, from the top) for a kind that reports it, each
38 px wide with its reading under it (`-12.0`, `-inf`, `4.5`) and its
whole name on hover. A meter that the engine does not send stays dark.
States read in words in a row over the history strip (out of every plot):
a gate's `Open` (success dot) or `Closed` (faint dot), the detector level
(`Detector -30.0 dB`), a limiter's detected peak.

**Blocks** (`screens/fx/blocks.rs`). What a graph does not set, and
everything that it sets too, is in blocks. A band's block has the band's
name in its band's colour (`Band 1`, the console EQ's `Low`), its `In`
switch in its title row (lit while the band acts: an EQ band's
`enabled`, a multiband band's `bypass` off), its shape or mode buttons (icons: bell, low shelf, high
shelf, high-pass, low-pass, each named on hover and for screen readers),
its value boxes, and for a band with a dynamic gain (a dynamic EQ or
multiband band) a bar of its gain change now, 0 dB in the middle (a cut
down, a boost up), with its reading. The band colours (`value_box::BANDS`,
eight that read as text on the dark surfaces; a cutting filter is green)
tie a block to its node and its fill in the graph: a click on either
selects the band (a 2 px border, a stronger fill; a larger node with a
light ring), and a pointer over one lights the other. A section with no
band (`Level`, `Time`, `Output`, `Key filter`, `Crossovers`; a block of
one choice takes the choice's name, such as `Type` or `Detect`; a
de-esser's frequency and Q are its `Filter`; a multiband's knee and output
its `Output`, apart from its `Crossovers`) has a neutral border. A
control whose switch is off (a key filter's frequency while the filter
is out, a delay's tempo and division while Sync is off and its time
while Sync is on) is dim and says so on hover; it still takes a change.
A block's layout is kept while its blocks and width stay. The blocks of a row share its width; a block puts its
value boxes in as many columns as hold their whole names. Where the
blocks would take too much height (a dynamic EQ at 1280 × 800, every
dense view on a tablet), the boxes are two lines (the name over the
reading) in more columns; a band's gain change bar moves into its title
row, or into a row of its own under the title where the title row has no
room (it always shows); a narrow band block's title is its number (as
its node's) and its shapes one button that steps through them. A name
leaves out its group's name (`Band 2 frequency` reads `Frequency`);
where even a two-line box is too narrow, a name is short (`Thr`, `Att`,
`Rel`; the whole name is in the hover and the accessible name). Every
kind is in blocks or on a face (the Valve Preamp and the Amp + Cab have
every control on their face): the time, modulation and colour kinds, the
transient shaper and a placeholder (read-only) too, by function (`Mode`, `Sound`
or `Level`, `Time`, `Filter`, each part of the catalogue, such as
`Voice A` or `Horn`, then `Output` last). A switch that does nothing now
(the delay's noise in its digital character) is dim and says why on
hover; it still takes a change.

**One click rule** for every control of an effect editor: a **double
click resets** (a value box, a knob, a fader, a graph node); a click with
no drag on a value box, or on a knob's reading window, types a value, as
Enter does with the focus; Ctrl-click (Cmd-click) resets too. Every
control types in the same card under it (`value_box::typing_card`). A
click starts a wait for a second click; a press elsewhere in that time
cancels it, so the card never opens during another drag. The wheel and
the arrow keys move every control the same way (a value box, a knob, a
graphic EQ fader, an EQ node's Q). Each parameter has one pending value:
the value that any of its controls sent last, by any way (a notch, a
key, a drag, a reset, a typed value, a graph handle, the touch slide, a
ratio button or lamp, Flat), holds until the show has it
(`rotary::pending`, read with the show's value by the view; at most 3 s,
for a refused or lost change); each new change replaces it. So a slow link loses no notch and nothing snaps back, and the graph
draws that value too. A stepped control moves one step a notch (a
trackpad's small travel adds up to a step). A reset sends the
parameter's default, also on a face knob whose travel (its model's part
of the range) does not reach it.

- A continuous parameter is a **value box** (`theme::value_box`), the one
  value control of every effect editor: a row with the name at its left,
  the reading at its right in mono, and a 2 px level bar along its foot in
  its band's colour (the accent outside a band), from the low end or from
  0 on a range across 0. A vertical drag moves it relative to where it is
  (Shift, or the pointer far to the side: finely, as **Drags** says); the
  wheel over it moves it (Shift: finely); a click or a tap brings it to
  the touch-and-slide fader (below), whose reading opens the number pad
  (§3.3); a double click resets it; Tab gives it the focus, then the
  arrow keys step it. Its accessible name is
  the parameter's whole name, its value the number and the reading. It is
  48 px high.
- An on/off parameter is a lit button named after it (`High-pass`), or a
  switch (`On`, `Off`) under its name in the rows; for screen readers it
  is a check box with the parameter's whole name.
- A choice is the segmented choice (§3), wrapping in its block; a choice
  of more than six (a delay's divisions) is a picker field under its name
  that opens its list. A picker, a face's button and a shape icon that
  take no input (offline, view access, a placeholder) are faint and say
  so to screen readers; what they show stays true (a band that is in
  shows in).
- A finger that touches a value box (or a face's knob)
  brings it to the **touch-and-slide fader**, a tall fader at the right
  of the meter column with the control's name at its top and its reading
  at its foot (a tap opens the number pad, with Default; a reading that
  does not fit leaves out its unit); a drag on the box itself
  moves it too. The fader moves relative to its value, and finely with
  the finger far to its side (§3.3, **Drags**). A face knob's fader moves
  as the knob does: its legend, its travel (the model's part of the
  range) and its sense (the opto's peak reduction slides up for more
  reduction). It shows only once a control was touched, so before that
  the display has its width. A graph handle takes a finger in 40 px,
  cut half-way to the next handle, so the nearer handle takes a touch;
  the distortion's ratio lamps and the FET's ratio buttons each take their
  own pitch. A face knob's fader closes when the model changes.
- **Faces** (`screens/fx/face.rs`, `theme/hardware.rs`,
  `theme/knob.rs`). The character compressor and the console EQ have a
  hardware-style face that follows the classic unit of its circuit
  family: its control arrangement, proportions, panel finish, knob,
  switch and meter types and places, legend style. It is Lambda's own
  vector drawing: no picture, no maker's name, logo, model number or
  product name; Lambda's model names stay. The original's own controls
  are the large primary ones in the original's places; Lambda's other
  real parameters (colour, mix, the key high-pass, and the times on a
  unit that has none) are small knobs and buttons in a plain strip along
  the foot of the panel. There are no dummy controls. A legend may carry
  the original's kind of name (`Peak reduction`, `Output gain`); the hover
  and the accessible name give the parameter's own. The faces:

  | Model | Archetype | Primary controls | Meter |
  | --- | --- | --- | --- |
  | VCA | the 1U VCA compressor/limiter (black, rack ears) | Threshold, Compression, Output gain; Below, Over and Above lamps from the detector | LED gain-reduction row |
  | VCA VU | its half-rack forerunner | three large knobs under a lit VU | VU |
  | Bus | the console bus compressor (dark grey, rack ears) | Threshold, Make-up; stepped Attack, Release, Ratio; Auto; an In button (the bypass) | VU at the left |
  | FET | the FET peak limiter (black) | two large knobs (Threshold in the input's place, Output), small Attack and Release, a column of ratio buttons 20, 12, 8, 4 | lit VU at the right |
  | Opto | the tube opto levelling amplifier (light grey) | Gain and Peak reduction either side of a large VU | VU |
  | Opto tube | the blue tube opto compressor | a row of pointer knobs: Threshold, Ratio, Attack, Release, Gain | VU |
  | Vari-mu | the large vari-mu limiter (a black plate in a grey hammertone frame) | big Threshold and Output, pointer knobs for Attack and Release (the original has no ratio control: Ratio is in the strip) | VU at the left |
  | Distortion | the modern character VCA compressor (black) | four large cream knobs (Threshold, Attack, Release, Output); ratio lamps 1:1 to 20:1, a click on one sets it, and the exact ratio in a value box at their right that moves it between them; Colour reads `Drive` | LED ladder |
  | Console EQ | the 1970s inductor console channel EQ (blue-grey) | stepped high-pass; dual-concentric Low and Mid (frequency on the outer skirt, gain on the cap, caps in the band's colour; on a touch screen two knobs side by side, as a finger cannot take the ring); High Q; the 12 kHz shelf | none (the graph is over it) |
  | Valve Preamp | a two-stage tube preamp (warm brown, brass-capped knobs) | Drive, Bass, Treble, Stage 2 (dim with one triode); the Stages buttons under a glass tube; Output and Mix in the strip | the tube: its heater and plate glow with the live input level and the drive |
  | Amp + Cab | a classic amp head (brushed gold plate, black skirted knobs) | the Amp model buttons; Drive, Bass, Mid, Treble, Presence, Output; the Cab buttons and Mix in the strip | ten drive LEDs, -24 to +18 dBFS (green, amber from 0, red from +6), from the `Drive level` meter |

  Each knob has its exact reading in a window under it (a tap brings it
  to the touch-and-slide fader, whose reading opens the number pad) and
  its whole name and value on hover. Its scale always
  has words: a stepped knob its steps (its end and middle steps where the
  words would meet the next knob), a continuous knob its end words, and a
  large one words at round values (1, 2, 5 and their tens) between. Both
  end words show or neither, and the knob gives up to a quarter of its
  size to make room for them; the words stay in a band over the knob that
  its legend never enters. **A face knob turns as its original does**
  (clockwise, a drag up, the wheel up and the Up key, and its scale words
  follow; its window shows the parameter's value and its accessible name
  stays the parameter's): the opto's `Peak reduction` lowers the
  threshold clockwise; the FET's attack and release are fastest fully
  clockwise; the vari-mu's threshold gives more compression clockwise;
  the opto tube's threshold runs 0 to -40 clockwise. The FET's large left
  knob is a plain `Threshold` and turns the threshold's way. The
  vari-mu's attack and release look like its six-position time constant
  switch (pointer knobs, six ticks numbered 1 to 6), and stay continuous.
  A legend never wraps: it is set smaller, then cut. Every model uses every
  control (`spec/dsp/character.md`, "How each model uses the controls");
  a face shows how its model reads them: a stepped knob or ratio buttons
  send only the model's steps; where the model clamps a time (FET's
  attack, 0.02 to 0.8 ms) the knob travels over that part only, and a
  stored value outside it keeps its value in the window, outlined in the
  warn colour, with `→ 0.80 ms` (the value the model uses, with its unit
  where it fits) on the line over the window between the end words, which
  stay so that the knob's direction reads,
  so a finger with no hover sees it; the hover gives both values and the
  range. While Auto release is
  on, the release window says `Auto` and the release is dim; the Key HP
  frequency is dim while Key HP is off. The VU needles and the LEDs show
  the gain reduction that the engine meters, the needle with a VU's
  ballistics (about 300 ms), so it reads less than the `GR` column, which
  holds the largest reduction of the last 2 s. A disabled effect does not
  run, so its editor shows no live value anywhere: no meter, needle, LED,
  lamp, detector reading, current point, history or spectrum, also while
  a last frame from before is still there. A lamp says `In`, `Bypassed` or `Disabled`; the
  face's ratio buttons and lamps and its In button show the keyboard
  focus; the compact Bus face keeps its In as a switch. The roomy face
  keeps its model's proportions at the card's width, its knobs up to
  120 px, centred in their cells, and is never narrower than its model
  choice in one row (520 px); a face goes beside its live part only where
  it stays roomy there, and then takes the whole height. A knob's typing
  card opens over its window, so the controls under it stay in view. A face that is
  not roomy (a touch screen, or where the roomy face and a readable live
  part do not both fit, as at 1280 × 800) is compact: its main part in
  one row across the width, the original's meter at its side, the knobs
  smaller (primary knobs at least 40 px on a touch screen, larger than the
  strip's 30 px, each taking a finger in 40 px), a one-row name plate; the
  strip's knobs have no word band over them. On a touch screen the model choice is a
  picker in the card's Key row, so the face keeps its height. Beside the
  face or under it, the live part: the transfer curve and the history
  strip. A face that leaves 240 px of the width at the whole height, or a
  tall face (the vari-mu) that gets more room so, has it beside; else it
  is under the face, 40 % of the height (160 px at least), with a history
  plot of 100 px at least (the plot itself, its rows under it apart) (on a tablet the face's rows give the room).
  The history always shows; a transfer curve under 110 px goes,
  and one under 130 px has no `In · Out` words and no depth handle on the
  threshold's. A face button's words never wrap. The console EQ's face is
  under its response graph, which keeps 160 px on a touch screen: there
  the face is one row, the drive and the output a fifth section, High Q in
  the Mid's title row and a quiet `Freq` and `Gain` under the two knobs of
  Low and Mid; a touch on a band's knob selects the band,
  and the selected band's title is underlined in its colour. The graph
  follows a face's knob while it is dragged or turned.

  The Valve Preamp and the Amp + Cab (`face::colour_view`) have no curve:
  the history strip is under the face, or beside it where the face leaves
  240 px of the width; the meters are at the right. As the character
  compressor's face, the face takes what a history plot of 100 px leaves,
  keeps its proportions at the width, and is compact where a roomy face
  does not fit the height (a one-row plate, no words under it). A choice is a
  row of push buttons, the current one lit; each button's accessible name
  is `Name: option` (`Cab: 4x12 Stack`), and where the whole words need
  more rows than the room holds, a button has the first word of its
  option (`Single`). The tube and the LEDs each have an accessible
  description with the live value (`Tube glow 40%: input -6.0 dBFS, drive
  12.0 dB`; `Drive level: 3.0 dBFS into the amp's stages`). A tube with no
  input, or bypassed, keeps a faint heater glow; a disabled face is dark:
  `Tube: disabled, cold`, the LEDs off.

A handle or a fader sends the same parameter set as its control; a drag
of an EQ node sends its frequency and gain in one request. A drag in
progress, of a handle or a control, shows over the show's value and the
curve follows it; else the view follows the show, so a change from
another client shows. A placeholder shows its controls read-only.

Graphs have the base fill, a hairline border and grid, and labels in mono
10 px in the dim colour. The frequency axis is logarithmic, 20 Hz to
20 kHz, with lines at 50, 100, 200, 500, 1k, 2k, 5k and 10k. The main curve
is 2 px in the text colour, dim when bypassed. A handle is a 7 px circle
with its number or letter (an EQ band's in its band's colour, a ring when
the band is out: off, or its frequency choice is Off); a read-only view
keeps in and out true and only has no hover and no drag. The curves come from the kernels (`Response`,
`Transfer`) and are computed only when a value changes; only the live
parts move: the meters, the detector dot and current point, the
analyser, the dynamics history, a dynamic EQ's live curve and the
delay's lit repeats. Each live part has its words or a legend, so it
reads without motion and without colour alone, and it comes only from
meters that the open view asks for: a closed view costs nothing.

- **EQ.** Gain axis ±24 dB, lines every 6 dB. The graph takes the width
  less the meter column, and all the height that the blocks under it
  leave (the blocks go dense to leave it at least 200 px, 160 px on a
  tablet). A label that would touch the one before it is left out. Under the
  whole response (2 px, the text colour) each band's own response is a
  line in its colour and a fill between it and 0 dB (stronger for the
  selected band; cached as one mesh while the curves stay). A band's node
  is a dot in its colour with its number (a ring when the band is out)
  at its frequency and gain (a band with no gain sits on its curve).
  Drag: across is the frequency, up and down the gain, in one request; a
  high-pass moves across only. A choice of frequencies (the console EQ)
  takes the choice nearest the drag. The wheel over a node, or an Alt
  drag up and down, sets the Q; by touch, two fingers on the graph set
  the selected band's Q (apart widens the band, a lower Q) and the band
  does not move meanwhile. A double click on a node resets the band
  (frequency, gain and Q); Ctrl-click or Cmd-click resets its frequency
  and gain. Under the graph, a block per band (its shapes, frequency,
  gain and Q; a dynamic EQ's threshold, ratio, range, attack and release
  too) and an `Output` block for the controls of every band. Where the
  blocks of more than eight bands do not fit under a graph of most of its
  least height (the 12-band EQ on a 1024 × 768 tablet), they show a bank
  at a time: six bands (else four, else three), with a bank switch at
  their left (`1–6`, `7–12`). The bank follows the selected band, so a
  click on a node shows its block, and a bank button selects its first
  band. The graph always has every node. The dynamic
  EQ adds its full-range response as a dim line, each band's gain change
  as a warn bar from its node and in its block, and, while a band moves
  by 0.05 dB or more, the live response (each band's gain plus its
  change now) as a dashed warn line, with `Live: the dynamic bands now
  (dashed)`.
- **Analyser.** Behind the EQ and graphic EQ curves, 61 bands from
  -90 dB: the spectrum into the insert as a shaded area (the segment-off
  grey), the spectrum out of it as a 1 px dim line, and each band's held
  peak (1.5 s, then falling at 20 dB/s, as every reading) as a faint
  tick, fainter than the EQ's curves and on its own scale (`-30`, `-60`
  dBFS at the right edge), the fill at a third of the segment-off grey and
  the line faint, so a flat EQ never reads as the spectrum; a held peak is
  a 4 px tick at its band's centre. The legend `Spectrum (dBFS, right
  scale): in shaded · out line · held peaks ticks`, or `Spectrum dBFS: in
  shaded · out line` where that does not fit half the graph (over the
  graphic EQ's bank, where no fader crosses it).
  `Analyser` in the view's first row turns it off and on (on at first);
  off, the view asks for no spectrum. A refused tap shows `Analyser busy`
  at the top right, in the dim colour.
- **Dynamics.** On top, the transfer graph and, beside it (under it in a
  narrow place), the **history strip**; the meter column at their right;
  the blocks under them (the mode, `Level`, `Time`, `Output`, `Key
  filter`). The graph is square, -90 to +10 dBFS on both axes, lines every
  20 dB and a dashed unity line, as high as the blocks leave (at most half
  the width). The threshold is a dashed line across the graph that drags
  across (it stops over the axis words), the knee a light accent band
  around it. The history strip (`screens/fx/history.rs`, kept in the UI
  from the meter frames while the view is open) is a plot of its own: the
  last 5 s of the input level as a shaded area and the output as a line on
  its level axis (-72 to +6 dBFS, words in a margin at its left), the gain
  reduction as a warn line down from the top on its own axis (0 to 24 dB,
  warn words in a margin at its right) and, for a gate, an open bar at its
  foot; its time ticks (`-4 s` … `now`) under the plot; over it a row of
  the states in words (the detector level, a gate's `Open` or `Closed`, a
  limiter's `True peak` or `Detected peak`), on the legend's line in a
  strip under 180 px; under it its legend, `Last 5 s: input shaded ·
  output line · GR (dB, right scale) from the top` (a gate adds `foot
  bar: open`), or `5 s: in shaded · out line · GR right` where that does
  not fit. No word is in the plot, so no trace covers one. A kind with no
  curve and no display would have the history strip as its display, as
  high as the blocks under it leave; the Valve Preamp and the Amp + Cab
  have it beside or under their face.
  The current point: the curve in accent up to the input level, dashed
  lines to both axes and `In -10.0 · Out -14.0 dB` beside the dot on the
  side with more room where it fits whole, else in the plot's top left
  corner, else not at all. The `GR` meter holds its largest reduction of the last
  2 s as a line on the bar and in its reading. The limiter's `Detect` choice
  (Sample, True peak) is with its other controls. Handles: `T` on the
  threshold drags across (the dual-threshold expander has `U` and `L`). A
  kind with one threshold has a depth handle between the threshold and
  the end that the curve moves: `R` for the ratio or range, `A` for the
  de-esser's amount; drag down is deeper. A double click on a handle or
  the threshold line resets it. The detector level is a dot on the curve;
  with a side-chain key it reads the key.
- **Key** (a kind that takes a side-chain key: compressor, gate,
  expander, dual-threshold expander, character compressor). In the
  view's first row: `Key`, a 150 px picker with the source in words (`Self`, or
  `Kick · Pre-fader`) and `Listen`. The picker opens a card, `Key from`:
  `Self`, then every strip in show order (the own strip reads `This
  strip`); a strip leads to its taps (`Pre-insert`, `Pre-fader`,
  `Post-fader`; the own strip only `Pre-insert`) and `Back`. A tap sends
  `SetKey`; `Self` clears the key. A refused key (a loop, a kind that
  takes none) shows the engine's reason in the notice. `Listen` is a
  toggle in the warn colour: on, the cue bus plays the key after its key
  filter in place of the solos; it stays on while the view is open and
  goes off when the view closes. A key that the engine uses late shows
  `Key late by 1.5 ms: its tap has more latency than this insert` in the
  warn colour.
- **Displays from the values** (`screens/fx/display.rs`), for the kinds
  whose kernel has no curve, as large as the EQ graph and laid out as it
  is (the display and the meters, the controls under them; at least 60 px
  high where many controls leave little, as the pitch shifter's two
  voices at 1280 × 800). Each draws the parameters as the kernel uses
  them, says its values in words (axis labels; at a handle while it drags,
  its name and value) and has an accessible description, one sentence
  with the values. A handle drags its one parameter, one request a frame;
  a double click, or Ctrl-click or Cmd-click, resets it. A time axis ends
  at the first of 0.1, 0.2, 0.5, 1, 2, 5, 10, 20 or 40 s that holds what
  the display shows, and keeps its end while a pointer is down.
  - Reverb: the level over time, 0 to -60 dB and below: the pre-delay as
    a light gap, then a straight fall (in dB) to -60 dB at the decay time
    after it; the highs as a dashed line that falls in the decay times
    1 − 0.9 × damping (half the effect in Classic mode), with `highs`;
    where the bass decay is not 1, the lows as a dashed warn line that
    falls in the decay times the bass decay, with `lows` (the time axis
    holds the longer fall). The eight early reflections are accent ticks
    at their delays after the pre-delay (by the size) and at their levels
    (by the early level; Ambience has its tap bank at full level, and the
    early level adds to it), with `early`. The wet cuts that act are in
    words at the top right (`Wet low cut 120 Hz · high cut 8.00 kHz`). `P`
    drags the pre-delay, `D` (at -60 dB) the decay.
  - Gated reverb: the gap, the gate open at 0 dB, then the release to
    -60 dB. `P`, `G` (where the gate closes) and `R` (the release) drag
    across.
  - Delay: the repeats as bars over time, each lower by the feedback, down
    to -48 dB (16 at most); with ping-pong, two lanes, `L` over `R`, a left
    input's repeats alternating sides. With Sync the time is the division
    at the tempo (at most 2 s). `T` on the first repeat drags the time (not
    while Sync sets it), `F` on the second repeat drags the feedback up and
    down. Live, a narrow accent bar in each repeat is the level that it
    carries now, in dBFS on the same axis: the input level of that
    repeat's time ago (from the view's 5 s history) at the repeat's level,
    the filters and the drive not counted; `Inner bars: the repeats now, in
    dBFS`. `Tap` in the title row sets the tempo from the second tap of a
    count (`lambda_model::TapEstimator`: taps at most 2.5 s apart, the mean
    of the last four gaps, 30 to 300 BPM) and, when Sync is off, turns
    Sync on in the same request, so the repeats follow the taps at once.
    It is lit while a count goes on; its hover gives the tapped tempo.
  - Chorus, flanger, phaser: one period of the LFO (its length in words on
    the time axis) at its shape and depth, -100 % to +100 %, the left side
    solid and the right side dashed at its phase (`L solid · R dashed`).
    The chorus models have their shape and phase built in (Chorus a
    triangle, 90°; Ensemble a sine, 60°; Dimension a triangle, 180°); the
    Doubler's random drift has no shape and says so. No handles: the
    controls set them.
  - Pitch shifter: each voice (`A`, `B`) at its interval (up, ±12
    semitones, with the fine cents) and its pan (across, `L`, `C`, `R`),
    with its interval in words, faint when its level is off.
  - Rotary 122: the rotors seen from above, the horn over the drum, each
    with its rate in words (`Horn · 0.8 Hz`, `Drum · stopped`), arrows
    round it for the speed (one at Slow, three at Fast, none at Stop; dim
    while bypassed or disabled), bright by its share of the balance, and
    the two mics in front at their spread. At the right: the `Speed`
    buttons (Slow, Fast, Stop; one lit), and a bar each for `Balance`
    (Drum to Horn, handle `B`) and `Mic spread` (Together to 180°, handle
    `S`), with their readings.
  - Sub Synth: a band map, 12 Hz to 1.5 kHz (log) by -36 to +18 dB: the
    bass band up to the frequency shaded, its edge a line (`band`); the
    sub an octave under it as a bar (`Sub`); the 2nd, 3rd and 4th
    harmonics as bars at their shares of the harmonics level (-6, -9 and
    -16.5 dB); the dry level as a dashed line (`Dry 0.0 dB`). A level that
    is off is an outline at the floor (`Sub off`). `F` drags the frequency
    across; `S`, `H` (on the 2nd harmonic) and `D` drag their levels up and
    down, and down to the floor is off.
  - Transient shaper: a test hit's level over time, -60 to +30 dB: the hit
    as it comes in (dashed; it falls 60 dB in 400 ms) and as it goes out
    (solid; `in dashed · out solid`). The attack gain starts at the onset
    and falls with the attack time; the sustain gain grows on the tail.
    `A` (one attack time after the onset) drags the attack up and down and
    the attack time across; `S` (on the tail) drags the sustain. The live
    gain change from the `GR` meter is in words at the top right (`Live
    cut 2.5 dB`).
  - Vocal Tuner: the live pitch from its detail meters, large: the
    detected note and the target note (`C#4 → D4`); the mode and the key
    at the top left (`Natural · C Chromatic`); the correction on a bar from
    -50 to +50 cents with its reading (`+30¢`); and one octave of keys,
    the scale's notes tinted, the root marked and the target note lit.
    With no voice it reads `Unvoiced`; with no live value (disabled, or no
    meters) `—`. No handles.
  - Harmoniser: each voice (`1` to `4`) at its interval (up: scale steps
    in AutoKey, semitones in Fixed, ±12) and its pan (across), faint when
    its level is off, with the note that it sings while the input is
    voiced (`V1 +2 → E4`); the mode, the key and the input note at the top
    right (`AutoKey in C Major · In C4`). The notes follow the kernel's
    scale rules (`lambda_dsp::fx::pitch_detect`, `spec/dsp/harmoniser.md`).
    No handles.
  - The reverbs, the LFO effects and the Rotary 122 have no live picture
    beyond their meters: the engine does not send an LFO's or a rotor's
    phase or a tail's level apart from the output, and a moving picture
    made in the UI would show nothing true.
- **Graphic EQ.** The band faders stay faders: that is what a graphic
  EQ is. `Flat` stands over the bank (then `Confirm flat: all bands to
  0 dB`, which sets the 31 bands in one request; Esc disarms), and beside
  it the `Curve` choice (Constant Q, Proportional Q, Digi-Q, Hybrid: the
  shape of every band, `spec/dsp/graphic_eq.md`), which the response
  follows; where the row does not hold both, the curve is in the `Output`
  block. Where the analyser's legend has no room left in that row, it is
  on a line under it. The bank
  fills the width less the meter column and a margin at each side, for
  the gain words at the left and the analyser's dBFS words at the right
  (outside the bank, which scrolls on a touch screen; the analyser's
  legend is outside it too) with 18 to 64 px per band (40 px
  at least on a touch screen) and all the height that the `Output` block
  under it leaves, and scrolls across where the bands do not fit. Its gain
  axis is ±12 dB, a band's range. Each fader reads as a fader at every
  value: a track, the part from 0 dB to its value lit, and a 20 px high
  cap with a line across it, painted over the response curve (1 px,
  faint), so a flat bank reads as caps. A fader acts as a
  value box does: a drag up and down (Shift: finely), the wheel, a double
  click or Ctrl-click (Cmd-click) resets it, with the focus the arrow
  keys step it by 0.5 dB, and a touch brings it to the touch-and-slide
  fader; its accessible name is its parameter's. The band frequencies are
  under the bank on two staggered lines (`20`, `25`, `31.5` … `1k`,
  `1.25k` … `20k`).
- **Multiband.** On top, a band map, the selected band's square transfer
  graph (its curve in the band's colour) and the meter column side by
  side, as tall as the blocks under them leave: the bands as regions of the frequency axis in their
  colours, split at the crossovers, the selected one stronger with a bar
  at its foot. Each region has its name and its gain change reading, and
  under them the change as a bar down from there. A crossover is a line
  with a numbered handle that drags across, between its neighbours only
  (`spec/dsp/multiband.md`); a double click resets it. A frequency word
  that a crossover line or handle would cross is left out. Under them a
  block per band (`In`, lit while the band is not bypassed; threshold,
  ratio, attack, release, gain, the gain change bar beside the cells or
  in the title row, where it fits with the short title), as a console's multiband screen has a column per band, a
  `Crossovers` block and an `Output` block (knee, output). A click on a
  region or a block selects the band.

While a view shows, it asks the mirror for its meters in each frame
(`Mirror::watch`): the detail meters of its FX, and for the EQ and graphic
EQ views, while the analyser is on, the spectra into the insert and out of
it (`SpectrumTap::Fx`); while Listen is on, key listen (`Mirror::listen`).
The session subscribes again when that changes, and
after a frame with no view it subscribes without them. A subscription
replaces the last one, so each one also holds the strips, the cue and
output meters (§5a), telemetry and MIDI. It asks only for what `Capabilities::meters` offers; without it, the
views' meters stay dark and they have no detector or analyser. A detail value that is
older than 0.5 s shows as none.

### 5.2 Library

The code is in `screens/library.rs`. The engine keeps the presets, shared
by every show on it (architecture §8.6): the factory presets, which are
read-only, and the user presets (`docs/remote-control.md`, Presets). A
library popover asks for its list when it opens (`PresetRequest::List`
with its filter, page after page until the total) and for the content of
a preset when it needs it (`Get`). An answer comes in a later frame; until
then the popover says `Loading presets…` or `Loading the preset…`, so a
slow link does not hold a frame. A recall is not a request: the popover
builds the same changes as Paste (§3.1) and sends them. A failure shows on
the banner, as any failed request does (a factory preset: `A factory
preset cannot change.`). Opening a library disarms any two-step action.

The list holds the factory presets first, in program order, then the user
presets by name, as the engine sorts them. A row has the name and, for a
factory preset, `Factory` at the right. It scrolls past 240 px.

- **FX library** (Library on an effect view): the presets of the
  instance's kind. A click on a row selects it and applies it at once,
  the values and the bypass, so the operator hears it: on the same kind
  these are parameter sets only. The popover stays. Revert puts back the
  settings that the instance had when the popover opened (kept in
  `View::library` while it is open); it is enabled while they differ.
  Closing the popover keeps what is applied. A plug-in's library shows
  only presets of the same plug-in (the same class ID on the same
  platform; a version change keeps them), and says how many it hides. A
  plug-in preset applies whole: the plug-in is replaced, with its state.
- "Save as new…" asks for a name and stores the instance's settings as a
  user preset; the list then shows it. For a selected user preset:
  "Rename", "Overwrite" (two steps: it stores the current settings in its
  place) and "Delete" (two steps). A factory preset offers none of the
  three and says that it is read-only.
- **Add from library** ("From library…" in the FX picker): the FX
  presets of the kinds that the engine runs, each with its kind
  (`Compressor · Factory`). A click adds the FX with the preset's
  settings at the strip's width and closes the popover.
- **Strip library** ("Library…" in the strip page header and in Strip
  settings): the strip presets. A click selects a preset,
  with no audition. "Recall options" are switches for what the preset
  holds: Inserts, Input and pan (onto a channel), Name and colour (off at
  first). "Recall", then "Confirm recall", applies them with the strip
  paste builder in one transaction and its parameter sets; the line on
  the banner names the preset and the strip. Rename, Overwrite (it keeps
  what the preset holds) and Delete work as above.
- "Save strip as preset…" (in the strip library and in Strip settings)
  asks for a name (the strip's at first) and what to store: the inserts
  always, "Input and pan" (a channel; on at first) and "Name and colour"
  (off at first). The input values are the trim, polarity, stereo mode and
  width, alignment and pan; a recall puts the stereo values only on a
  stereo channel.
- **Preset files**, under the list of the FX library and of the strip
  library, in an app with file access (`FileLink`): "Export…" keeps the
  selected user preset as a file (`<name>.presets`), "Export all…" keeps
  every user preset in one file, and "Import…" opens a preset file (or a
  `.preset` file of an engine's store). The engine builds and reads the
  files with the bytes of their plug-in states (`PresetRequest::Export`
  and `Import`, chunk by chunk), so a plug-in preset moves whole. A line
  shows the progress (`Exporting: 12 of 40 KB`, `Importing 12 presets: …`),
  then the result in success or fault colour. Import checks the file
  first, as the engine will: a file that is not a preset file, one of a
  newer build (`… is from a newer Lambda (preset format 2; this app reads
  up to 1). Update this app and the engine to import it.`), one with a
  factory preset or a preset that is not valid is refused at once. Then
  it reads the whole list: when the file replaces a user preset (the same
  ID) or has the name of one, a warn line says which, and "Confirm import"
  needs a second click; Esc or Cancel cancels it. The transfer goes on
  while the popover is closed; a factory preset does not export.

### 5.3 Inserts: states, IN, the menu and the drag

The code is in `screens/inserts.rs` (the menu, the scene popover and the
drag, for the mixer slots and the strip page blocks), `screens/editor.rs`
(the blocks) and `screens/strip.rs` (the slots and `SlotState`).

A tile (a mixer slot or a strip page block) shows the first state that
applies: Rejected or Missing (fault), Disabled, Not running (a
placeholder, including a plug-in on a surround bus), No runtime (a
plug-in rack with no runtime), Fallback (a plug-in rack playing dry
audio after a fault), Bypassed, Ready.

| State | Outline | Dot and word | Name | IN |
| --- | --- | --- | --- | --- |
| Ready | card | success, `Ready` | text | lit |
| Bypassed | card | faint, `Bypassed` | dim | off |
| Disabled | faint dashed | faint, `Disabled` | faint | none |
| Not running | card | faint, `Not running` | faint | off, inert |
| No runtime | card | warn, `No runtime` | dim | as before |
| Fallback | card | fault, `Fallback` | warn | as before |
| Rejected | card | fault, `Rejected` | fault | as before |

Bypassed keeps the FX in the chain with its latency. Disabled takes it out
of the DSP: no load, no latency, no rack slot; it keeps its settings and
its place (architecture §5). An FX that the recall safes keep safe (its own
FX rule, §6b) has a `Safe` chip in warn before the dot; `S` on a narrow
block and on a mixer slot.

**IN.** A strip page block with an FX that is not disabled has an IN
button at its bottom right, 28 by 22 px (the toggle height). One click
bypasses the FX, or puts it back in: a parameter set (`FxBypass`), as
Bypass on the page. It does not select the block, and two fast clicks on
it do not open a plug-in's window.

**Narrow blocks.** The nine blocks fit at a 1280 px window (54 px inside
a block). On a narrow block these give way, in order: the word or the
gain reduction in the last row, when it does not fit beside IN (the dot
and the outline still say the state); on a block with the small curve, the
reading, for the name; `Insert 3`, which becomes `3` when the safe mark
and the menu button need its room. The name stays; where the kind's name
does not fit, the block shows its short name (`Comp`, `EQ 4`, `HP/LP`, as a
console's strip prints it), never a cut one. A plug-in keeps its own name.

**The menu.** A secondary click or a long press (touch) on a tile, or the
menu button `…` (22 px, at the top right of the selected block), opens the
insert menu. Its entries, in order, each only where it applies:

- Open editor, or Close editor while the window is open: a plug-in that
  runs and is not disabled, while the engine shows editors and the
  plug-in did not say that it has none.
- Parameters, `✓` while on: the same plug-in, on its open card on the
  strip page, while the engine streams editors. The card shows the
  parameter page (§5) in place of the editor; a click again, or "Show the
  editor" on the card, goes back.
- Bypass, or In while bypassed. Not for a disabled FX; off for a
  placeholder.
- Disable (`No DSP, no latency`), or Enable: one `SetFxDisabled`. A
  refused Enable shows the engine's reason on the banner.
- Latency compensation, `✓` while on: an FX with latency (a native kind
  with latency at the show rate, or a plug-in) that is not disabled. A
  click sends one `SetFxUncompensated`. While it is off, a warn line under
  it says that the strip arrives late by the FX's latency and can comb
  where the same signal reaches a sum by two paths (architecture §5).
- Copy, into the clipboard of §3.1. For a plug-in whose state is not in
  the show, a dim line says that a copy holds its values only; "Store
  state in show" on its page (§5) puts the state in the show.
- Paste FX, with an FX copied: a new FX with the copy's settings, at this
  strip's width. On a filled position it replaces the FX and its
  settings, after a second click (`Confirm: replaces this FX`).
- Paste settings: only onto an FX of the copied kind, and for a plug-in
  of the same class on the same platform (not the same name). It sets the
  values, the bypass, a plug-in's values and, when the copy holds one, its
  state (`SetPluginState`). No structure changes. (The Paste verb of §3.1
  picks one of the two by the kind; the menu names them.)
- Recall safe, `✓` while on: one `SceneRequest::Safes` with the FX rule
  added or removed. The other rules stay.
- Update in scenes… (a show with scenes): a popover with All scenes (every
  scene that is not locked; the default) and the scenes to pick from; a
  locked scene says `Locked` and cannot be picked. A line says what
  changes (`Updates 2 scenes, 1 locked scene skipped.`). Apply sends one
  `SceneRequest::Capture` of the FX rule (the request of Update across
  scenes, §6b), and the banner says `Updated 2 scenes, 1 locked scene
  skipped.`
- Move left, Move right: a drag onto the next position, as below.
- Remove, then Confirm remove.

An empty position's menu has Add FX… and, with an FX copied, Paste FX. An
action closes the menu; Esc and a click outside close it too.

**The drag.** A press on a tile with an FX that moves 6 px or more is a
drag (egui's click distance), so a tap, a double-click and a long press
stay what they are. No drag starts while a popover is open. Over a target,
the position has the accent ring and says what the drop does:

- `Move here`: an empty position of the strip, or on the mixer, of
  another strip of the same width. One `MoveFx`.
- `Swap`: an FX of the same strip. One `MoveFx`: the FX in the target
  position takes the position that the dragged one leaves.
- `Copy here`, with Alt held (Option on macOS) at the drop: an empty
  position of any strip, as Copy then Paste FX.

A filled position of another strip is not a target. On the strip page, the
dropped FX's position becomes the selected insert. A move asks for no
confirmation. It changes the signal chain, and when it changes a plug-in
rack, that rack starts again: it plays its dry signal for a few blocks,
then fades in (architecture §5.1).

**The channel step.** A step to another strip (previous and next on the
strip page, a name tile, Left and Right) keeps the selected insert
position (`View::insert`): the page opens the same position of the new
strip, its FX or the empty view. An open plug-in window stays with its own
FX.

## 5a. Meters

The Meters screen (`screens/meters.rs`, the tab after Strip) shows every
meter at once, in sections: Loudness (when the engine has the meters of
the metered taps, `Capabilities::loudness`), Channels, Buses, Outputs and
Cue. Each section
is a row of cells that wraps to the window width, with a dBFS scale (0, 6,
12, 20, 40) at the left of each row; the screen scrolls when the show is
large, with its scroll bar always in view, and only the cells in view are
drawn. A cell is 48 px wide: the latch line, a vertical meter 160 px tall
(one bar per audio channel: up to 12 narrow bars with hairline gaps for a
surround bus), then the number in mono 10 px and the name, cut with an
ellipsis. A metered tap's loudness bars are flat bars with square ends,
each with its name over it (`Short term, LUFS`, `True peak, dBTP`,
`Correlation`) and its scale under it; a target is a 2 px accent tick
across the bar.

- Channels and Buses, in show order, numbered as on the mixer (`01`, `M1`,
  `B1`). A strip's meter reads the tap of the tap choice over the
  sections: Input, Pre fader or Post fader (the default; `View::meters`,
  UI state). Beside it, a 3 px bar falls from the top in warn: the
  largest gain reduction of the strip's running inserts, 0 to 24 dB. A
  click on a strip's cell selects it; a double-click opens it on the strip
  page.
- Outputs: each I/O output channel that has a patch, in channel order,
  `Out 3` with the name of its source. Cue: the cue bus, left and right.
  Both only when the engine sends the cue and output meters
  (`Capabilities::meters`).
- A show with no channels and no buses shows one line: `Nothing to meter:
  the show has no channels and no buses.`
- Loudness (`screens/loudness.rs`). One row of actions: `Target: -23 LUFS`
  and `True-peak limit: -1 dBTP` each step to the next mark (none, then
  -23, -24, -18, -16 and -14 LUFS; none, then -1, -2 and -3 dBTP; one
  `SetLoudnessMarks`), and `Meter 02 Vox · Post fader` adds the selected
  strip at the tap choice (`SetLoudnessTap`; off at 4 taps). Then a card
  per metered tap, in show order, 720 px wide: the tap's name (`M1 Main ·
  Post fader`), `Running` (success dot) or `Stopped` (faint dot), and
  Stop or Start, Reset and Remove at the right; a line in mono with
  `M -22.0  S -23.4  I -23.0 LUFS   LRA 6.5 LU` (`--` with no value, and
  `480 frames lost` after a full ring); a line with `TP -1.5 / -2.0 dBTP
  max -0.8   Corr +0.75` (no correlation on a mono tap); and three bars:
  short-term loudness and the true peak from -60 to 0 with the target and
  the limit as accent lines (the fill is warn over the mark), and the
  correlation from -1 to +1. A click on a card selects its tap (UI state,
  `MetersView::loudness`; the first by default) for the goniometer at the
  right: 168 px square, the pairs as dots rotated by 45°, so a mono signal
  is a vertical line (`M`) and an inverted side a horizontal one (`S`),
  with the tap's name under it. With no tap: `No metered tap. Select a
  strip, pick its tap above, and meter it.` LUFS and dBTP are loudness and
  signal peaks; nothing on the screen is a sound level in the room.

Every meter shows the level with the held peak (1.5 s, then 20 dB/s). The
segments over -3 dBFS are in the fault colour when lit. The top segment
is the peak lamp: warn while the held peak is within 3 dB of full scale,
with no word.

A meter latches clip when a sample peak at any of its taps reaches -0.1
dBFS (the engine's peak is the largest of its meter interval, so no over
is missed). The latch is `Clip` beside a fault dot: in the cell's latch
line, on the mixer column over the fader, on the name bar tile in place
of the level (not while the tile shows its send in a mix), and on the cue
column. It stays until the operator clears
it: a click on it clears that meter, and "Clear clips" (here and in the
cue column) clears all. The latches are UI state (`View::meters`): each
client has its own. The mirror keeps the time of each meter's latest over
and the view the time of each clear, so a meter is latched while its
latest over is after its latest clear.

The session subscribes to the meters of every strip on every screen, so
the latch sees strips that are not on the shown layer. The engine meters
every strip on the DSP side anyway (architecture §5.2); a subscription
only adds the strips to the 30 Hz frame. When `Capabilities::meters` says
so, it also subscribes to the cue and output meters, on every screen; an
engine without them gets no such request, and the UI shows no cue or
output meter. With `Capabilities::loudness` it subscribes to the meters of
the metered taps (`Subscribe::loudness`) on every screen, and to the
goniometer of the selected tap while the Meters screen shows it
(`Mirror::watch_goniometer`, as `Mirror::watch`).

## 6. Setup

Five sections on a rail at the left (Show, Audio, Control, Engine,
Clients), as the mixer's layer rail: each a button 176 px wide and
`CONTROL` high, the shown one filled with the accent. Each section has a
row of sub-tabs (`setup::Page`), and each sub-tab is a page of cards of
at most 620 px (`theme::CARD`), in columns from the left
(`widgets::card_columns`, `widgets::titled_card`). With the content of
the picture tool's fixture no page scrolls at 1920 × 1080; a page with
more scrolls on its own, not as one long Setup. The pages and their
cards, in order:

- Show (the default): Running show (the running show); Library (the show
  library; the autosaves).
- Audio: Devices and network (the audio device: the clock sources,
  Refresh, more devices and the clock: rate, block, channels; network
  audio); Preamps; Preamp drivers.
- Control: MIDI (the MIDI map and the new binding; the MIDI inputs and
  outputs); Surface (the Mackie Control surface; the ports of the unit
  in Edit); OSC (OSC; object renderers).
- Engine: Session (the engine settings: where the costs come from, the
  admitted load, name, workers, budget; the session); Plug-ins
  (plug-ins; on a host with one, the Windows VM); Status (what the engine
  reports: kind, rates, block, latency, and the backends; DSP time).
- Clients: Remote clients (the paired clients, each two lines with
  "Change…" for its access picker; a new client, while the list shows).

In a card a label and its value share a row: the label in a column of
190 px, centred on the 48 px row as its field is; text fields, list rows
and status values fill the card's width (a number keeps its field).
Revert and Apply sit at the right of the foot of the card that they act
on; Revert drops the card's drafts. A destructive action stands on a
line of its own with its line of what it does (§2.2), never at the foot
of the window. The display scale and the surface lock are not in Setup:
they are in the Screen panel (§3).

The DSP budget notice's "Setup" opens Engine › Session. A change of
page ends what waits for a second click there (a confirmation, except
"Measure again" from the budget notice when Session opens; Revoke; a
picked clock source; an import with a conflict), and MIDI learn stops
while another page shows, also for a message in the frame of the tap. A
drop of a VM installer and an export or import of a show file work on
every page. An accepted installer drop opens Engine › Plug-ins; each
answer of the file dialog, other than Cancel, opens Show › Library,
where its result, progress or confirmation shows.

A MIDI map row says what the binding does in words: "Ch 1  CC 7 → Kick
fader", "Ch 1  CC 20 → toggle bypass, Compressor on Vox insert 2", "Ch 1
Note 36 → set source to B, Vox", "Ch 1  Note 60 → Scene: Go", "Ch 1
Note 70 → Clear solo". The new binding picks Fader, Pan, Mute, Recall
scene, Scene step, Cue level, Clear solo or Parameter. Recall scene lists
the scenes. Scene step lists Go, Next, Previous and Undo: each press steps
through the scenes as the Scenes screen's buttons do. Clear solo has no
target: each press clears every solo (`MidiAction::ClearSolo`), and it
shows nothing on the controller. Parameter lists "Groups, monitor and
signals" and the strips, then the parameters of the one picked: for a strip
its base parameters, sends, FX and solo; for the first row every DCA fader
and mute, every mute group switch, the cue dim, dim level, mono and PFL
trim, and the generator's and talkback's values. Then what the binding does, as the
parameter's values allow: a continuous number has Range; an FX toggle or
choice has Step (a knob steps through the values) and "Set to" each value,
with its label; a stereo mode has Step and "Set to" each code, 0 to 5; a
switch (mute, polarity, follow pan, send on, FX bypass) has Toggle, "Set
to on" and "Set to off"; the source, a send tap and solo have "Set to"
each value. Learn then binds the next message, or
Add binding the message entered by hand.

The "Running show" card has the running show's name, Rename, Save, "Save as…" and
"New show…". New show asks for a name and one of the four starters, each
with one line of what it holds, and Create needs a second click: the new
show replaces the running show. The library lists the stored shows; for
the selected one it has Load and Delete (each needs a second click),
Rename and "Export…"; then "Import…" and Refresh. Export keeps the stored
show as a file on this device (a save dialog on the desktop, a download
in a browser); Import sends a show file to the library. The UI reads the
file first and says at once when it is not a show or is from a newer
build; a file whose ID or name the library has needs a second click, with
the reason. A line shows the progress in KB and then the result, in the
success or fault colour. Under it, Autosaves lists the engine's autosave
generations, newest first, with their UTC times (the hash that names
each one is not shown); "Load this autosave" needs a second click, as Load
does. The pick and the load name the autosave by its hash: when the engine
wrote newer ones since the list and that one is gone, the load fails with
"That autosave is gone", and the list reads again.

A running show that did not load at the engine's start shows as a Show
banner in the fault colour: why, which show runs now, the scenes that lost
their stored values (by number and name), and where the file is, with
Dismiss, which clears it for every client.

The audio device card lists the devices as clock sources, with Tunnel and (where
the engine runs it) AES67; a pick asks before it switches. On a Core Audio
clock, "More devices" follows: a switch for each other Core Audio device
and each stored device that is gone, with its channel counts. A stored
device that is gone says "Not connected" and that its channels are silent.
A device that is turned on goes to the end of the list: its channels come
after the others on the Patch screen. Apply sends the list; it starts a
new session, so it needs a second click. The host's reason why connected
devices are silent shows under the list. Refresh lists
the devices and the MIDI inputs again. Then the show rate ("Use 96 kHz"
needs a second click; the line "A rate change stops the audio for a
moment." is under it before the first), the block size, and the channel counts with the
names of the open device. The block size is a control only for a local
device that takes one; for JACK, Tunnel and AES67 it is read-only and says
who sets it.

Audio › Preamps (`screens/setup/preamps.rs`), when the host knows a
preamp target or the show holds a preamp (else one line says that there
is none): each target with its inputs
(`In 3`) and `Offline` when its device does not answer; then Owner, a
switch that sends the whole new owner list (`HostChange::PreampOwner`):
only the owner changes a preamp; and "Add to show" (a preamp with the
device's true values, so nothing moves). A preamp of the show has
"Remove from show" on a line of its own, away from Owner and "Move to…",
with two steps and the line "Its scenes forget it, and this engine stops
changing it. The device keeps its gain." A preamp
of the show that no backend knows reads "Offline: no backend knows its
input", with the same Remove; a driver preamp reads why instead, in the words of
the strip page. An input whose offer the host refuses (the offer's own
check, or the driver's list of bad offers) has no "Add to show" and a warn
line with the fault: "Its offer has more than 8 gain spans: it takes no
value and cannot be added." (also "a value that is not a number", "limits
in the wrong order", "a gain step that is not valid", "more than 512 gain
values"). A driver target is named by the driver's title and the host's
name of the target, and lists no inputs on its first row: its link does.
A driver preamp of the show then has "Feeds" with a picker of its link
(`In 3`, or "Not linked" with the warn hint "Link it to the input that
carries its audio."). The picker opens a list of the engine inputs by
their patch names, each with the channels that it feeds, or "linked to"
the preamp that has it; the linked inputs are lit, and a click adds an
input or takes it out (`SetPreampLink`, the whole new link). An input of
another preamp stays in the list: the engine refuses it, and the notice
says "Input 3 is already linked to another preamp". Every preamp of the
show has "Move to…": it opens, first, the warn line "Lambda then owns the
input of the new device and sends gain and pad; 48 V stays as the box has
it.", then the free targets (no preamp names them, the offer is good, and
a preamp with a link moves only to a driver target); a click sends
`MovePreamp`. With no owner, a dim line says that this engine
changes no preamp.

Object renderers (`screens/setup/renderers.rs`), under OSC: each renderer
of the show with its address, port and protocol (`192.0.2.10:4001 ·
ADM-OSC`), then the host report's counters (`Sent 1200`, or in warn
`Sent 1200 · 3 errors · Connection refused (os error 111)`; `Nothing
sent` before a report), Change and Remove (a second click, "Confirm
remove": the channels that name its objects name none after it). "+ Add
renderer" and Change open one form: Name, Address (an IP address; any
other text says `Not an IP address. The host does no name lookup.` and
the button stays off), UDP port (4001 at first), Protocol (ADM-OSC, the
only one), then "Add renderer" or Apply, and Cancel. With none, a dim line
says what a renderer gets; when the engine's host sends no positions
(capabilities key 62 empty), a warn line says so and that the show keeps
them.

The host settings are host requests, the same on the in-process and a
remote link. MIDI inputs and MIDI outputs are switches, one per port that
the host lists; a set port that is missing says so. A MIDI output gets the
value of each binding (feedback for motor faders and lamps). The Mackie
Control surface lists its units from left to right ("1 · Main unit",
"2 · Extender"), each with its state in words (Connected, No answer with
what to check, Port lost with the port, or Not applied for a unit that
the draft changed) and its ports, Edit, Move left, Move right and (an
extender) Remove; then "Add extender" (at most 3), the input and output
switches of the unit in Edit, picked in any order, and "Rec buttons":
Off or Source A/B. A port of the MIDI map or of another unit is off and
says why on hover. The operator edits a draft: it stays until Apply makes
it the host's settings, a refused Apply keeps it with the reason, and
Cancel drops it; "Remove surface" (two steps, with the line "The faders,
keys and lamps of the surface stop. The show does not change.") turns the
surface off. Network audio has a Tunnel `On | Off` switch, text fields for
Tunnel paths A and B (while Tunnel is on) and the AES67 interface
(`IPv4[/PREFIX]`, checked before Apply; On needs path A) and the PTP
master switch with its Priority 1 field. Off sends no Tunnel path, as
the host reads it, and keeps the typed paths in the UI for the session:
On brings them back. Plug-ins has "Scan
again" and a Scanning state. On a host that runs plug-ins it then has one
row per qualified platform and block size ("Native, 64 frames: rack time
[300] µs", with "changed" on a row that the operator changed), the worker
cap, Apply, "Reset to measured values" (only while a row is changed) and
one line of help: a rack is refused when it has less time than this in a
block; a lower value admits more plug-ins and can cause drop-outs. Under
it, "Plug-in costs": for each plug-in class its stored costs, one line
each ("Glue Compressor 1.2.0 · Native", then "64 frames, 48000 Hz · 450 µs ·
learned, advisory"; "imported", or "imported from another machine" in the
warning token), a "Clear" per class and "Clear all costs", each on a
second click ("Confirm clear"; the first click of a "Clear" arms its
class, not its row, so a row that moves keeps the arm); the screen reads the settings again
after it. With none: "None stored: admission does not count plug-in
CPU." One line of help: an imported cost can refuse a show, and clearing
one starts a new session; a learned cost only warns.

Preamp drivers (`screens/setup/drivers.rs`), in Audio under the preamps: each installed driver
of the host report with its title, then its name and version (`ah-dt
0.1.0`), a state with a dot (Off, Starting, Running, Stopped, "Cannot run")
and its action. Above the list, one dim line: "A driver is a program that
runs with the engine's rights. Turn on only drivers that you trust." "Turn
on" needs a second click ("Confirm turn on", with the warn line "Turning
it on runs its program with the engine's rights. Esc cancels."). The
first click arms the driver by its name and its state, not by its row: a
package that sorts in above it does not take the second click, and a
change of its state disarms it. "Turn off" is one click; each is
`HostChange::DriverOn`. After the second click the driver reads Starting
while the host hashes its package. A driver that cannot
run has "Turn on" off (or "Turn off", while the host settings still have
it on). Why a driver does not run is a warn line: "Changed
since it was turned on: turn it on again to run the new files.", "Not for
this platform or protocol: <reason>.", "Stopped: <reason>."; a stopped one
that the settings have on also has "Start again"
(`HostRequest::StartDriver`), and one whose turn-on failed has "Turn on"
again. Its counters, when not
0, are one line (`2 dropped · 1 gains off the offer · started 3 times`;
the starts from 2), in warn when it dropped a value or a gain was off the
offer. Each text setting that the driver's manifest lists (the host
report's driver `settings`) has a field, labelled with its title, also
before a value is stored; a stored value whose key the manifest does not
list (an older version's key, or a manifest that does not read) has a
field labelled by its key. A change is sent (`HostChange::DriverSetting`)
when the field is committed (Enter, or the focus leaves it), not on each
key, and Esc drops it. With no driver installed, one line: "No driver is
installed. To install one, copy its folder into <data
directory>/preamp-drivers/." Plug-ins shows the host report's
`plugins` line above "Scan again" in warn when plug-ins do not run (the
helper programs are missing), and the plug-in browser of the FX picker
says so in one line in place of its list. The engine settings have "Costs":
"Estimated costs" or "Measured on this machine", and "Measure again"
(`HostRequest::MeasureCosts`), which needs a second click ("Confirm
measure"), as "Restart the engine"; while it is armed, the warn note
"Measures how long each block of processing takes on this machine. Audio
stops for some seconds. Close other heavy apps first." shows; the row says "Measuring on this
machine…" until the new session, and a refusal gives its reason. The
session has "Restart the engine", two steps, with the line "A new session
stops the audio for a moment. It clears DSP faults and opens the clock
again." A
change that starts a new session (workers, budget, a new rate, the block
size, the extra devices, a rack time, the plug-in worker cap, a reset of the rack times or an interface of the running clock, a restart) needs a second
click and says that audio stops for a moment; Esc cancels. Under each
group, the host's answer: "Saved.", or "Not saved" with the reason.

On a host with a Windows plug-in VM (`HostReport::vm`), "Windows VM"
follows Plug-ins in Engine: the state (Off, Starting, Ready, Failed), the
live ports (with dead port numbers when any), and a line each for a
needed update and a running installer.
"Restart VM" needs a second click, with the line "VM plug-ins pass dry
audio while the VM restarts."; "Reset VM" needs a second click and says
that the plug-ins and licences on C: are deleted. "Show screen" docks the VM
screen full-width above the Engine section, as the plug-in page docks a
streamed editor (section 5, "Plug-in editor"): the same picture,
pointer, wheel and keys, with the positions in screen pixels. The client
that shows the screen holds it; another client sees the picture and
"Take control". "Hide screen" ends the pictures. One dim line says how
to install: the operator drops an installer (`.exe` or `.msi`) on the
window while Setup shows; the UI has no file dialog (section 7). The
session sends the file to the engine, the line becomes "Sending NAME: X
of Y MB", and the installer then runs on the VM screen. A drop while an
upload is in progress gives the notice "An installer is already being
sent."; a drop of another file type or while the VM is not ready gives a
refusal notice. A plug-in insert whose rack runs nowhere has the state
"No runtime", and its plug-in page says why; a rack in fallback has the
state "Fallback", its fault and counters on the plug-in page, and a
banner notice.

## 6a. Patch

A switch at the top shows the patch as a list, a matrix or the routing
overview (below). Where the
backend names its channels, every label of an I/O channel has the name
after the number, `In 3 · capture_3`, cut at its start when long.

Over the input list, and on the Recorder screen in the Recorder card, the
**virtual soundcheck** section has one action, "Virtual soundcheck…",
with the count of channels that have a B patch. It opens a panel before
anything changes:

- What Start does: `Start puts 24 channels on their B source. 8 stay
  live.` A channel stays live when it has no B patch, or when the
  operator marks it "Stay live" in the panel (kept in the show, so it
  counts at every Start).
- Where the B sources come from: `B sources: Play 1–24, file
  take-003.wav.` A warn line says when the player holds no file, when the
  file has fewer tracks than the patch reads (`It has 16 tracks: the
  tracks after 16 are silent.`), when the player is stopped, and how many
  channels take B from a live input.
- One row per channel: its name, its B source (`Play 3`, `In 12`, `No B
  patch`), its source now (while on: `On B, before A`; a change by hand
  shows `· changed by hand` in warn) and "Stay live" (disabled, with the
  reason, for a channel without a B patch and while the mode is on).
- "Start: 24 channels to B" (one request that names the channels of the
  list; the engine switches them in one change, or, when its own list
  differs because the patch or a Stay live choice changed since, changes
  nothing, and the notice says `The patch changed. Look at the list
  again.` while the list shows the show of now) and Close. While the mode is on the panel stays open and has
  "Return to live", which puts back the source of each channel from just
  before Start: a channel that was on B stays on B.
- The recording patch: "Patch all channel inputs to Rec" ties each
  channel's A input to the next Rec tracks, in channel order (a stereo
  channel takes two); "Patch Play tracks to source B" patches the same
  tracks of the player to source B of the same channels. Tie lines, not
  direct outputs: the take holds the inputs as they came, before trim and
  processing, so playback through the same channels sounds as the live
  inputs did. A shortcut that replaces a feed (another source on a Rec
  track, another B source) names it and asks for a second click, as a
  patch that replaces does; one that replaces nothing acts at once; one
  that is in place says so. The prompt is the matrix's Replace prompt: it
  holds the device, the edits, what they replace and all their spans, and
  the revision shown; when any of them changes under it, it ends with `The
  patch changed. Select again.` and the second click sends nothing.
  Replace sends on the revision shown, and Cancel (or Esc) ends the
  prompt. Channels that do not fit on the tracks are counted.

While the mode is on, the top bar of every screen shows `Virtual
soundcheck: 24 channels on playback` in warn (`on source B` when a B
source is a live input), and "Return to live" beside it. A click on the
words opens the panel. The panel says that scene recalls leave source A
and B while the mode is on, and that a scene stored then keeps the live
source. The per-channel `A | B` choice of the input list stays; a change
there while the mode is on shows in the panel.

The list puts the inputs beside the outputs where both fit. On a narrower
screen (a tablet) it is one column that scrolls only down: the
inputs, then the outputs, direct outputs, tie lines and alignment groups.
There each channel's row wraps: its name, width and `A | B` choice, then
`Source A` and `Source B`, each with its picker.

A surround bus in the output list shows its format (`5.1`) and, under its
row, each output it feeds by its channel's name: `Out 1 Main L · Out 2
Main R · Out 3 Main C · Out 4 Main LFE · …`.

**Tie lines.** After the direct outputs, a "Tie lines" part lists each
input that feeds outputs straight (`In 3 · capture_3`, `Play 5`), with no
channel, gain or processing between, as the direct outputs list: its
output pickers and Add output. "Add tie line" opens a picker of the
inputs (the clock's, then the player's tracks), each with the outputs it
already ties to; a pick opens the output picker of that tie line (the
clock's outputs, then the recorder's tracks), so `In 1 → Rec 1` records a
raw multitrack. A tie line is mono, bit-exact, and plays at the minimum
latency outside the alignment groups, so it has no group picker. Its name
in every picker and prompt is `Tie line from In 3`.

In the list, each output that a bus, the cue bus, a direct output or a
tie line feeds has a small vertical meter after its picker, one bar per channel, of the
signal as it leaves the engine, when the engine sends the output meters.
The matrix has no meters.

**Alignment groups** (architecture §5). The list ends with an "Alignment
groups" part: a dim line says what a group does, then one row per group,
the default group first. A row has the name (a text field for a show
group: Enter or a click elsewhere renames it), the latency now from the
capabilities (`2.83 ms · 136`; in warn with `, over` while the longest
path is over the fixed latency, and a hover gives both numbers; `–`
before the engine says), and the fixed latency: Fix holds the group at its
latency now (less the AES67 receive delay, which the fixed value leaves
out); a fixed group has its value in ms with Apply, and Auto. A show group
has Remove, then Confirm remove; its outputs return to the default group.
Add group makes `Group N`, up to 16. While the show has a group, each
output in the lists has a group picker after its output picker (and
meter): `Default` in dim, or the group's name. It opens a popover of the
groups; a pick sends one `SetOutputGroup`. A moved output and a new tap of
a direct output keep the output's group; a patch from the matrix that
replaces the source of an output keeps the output's group too (the
model's rule for `PatchOutput`), and a patch on a new output is in the
default group.

The matrix has two grids in scroll areas: channels against backend inputs
(Source A or B, chosen over the grid with the segmented look of List,
Matrix and Routing), and output sources (buses, the cue
bus, the direct outputs in use, the tie lines in use) against backend
outputs; "Add tie line" under the output grid opens the tie line picker.
The row names and the column numbers stay in view. The host's player
tracks (inputs) and recorder tracks (outputs) are their own column group
after the clock's channels, folded until the operator opens it with its
switch over the grid (`Play 1–64`, `Rec 1–64, 3 patches`: the count says
that a folded group is in use). Open, its columns are numbered `P1` or
`R1` after a line; a row's range never crosses from the clock's channels
to the tracks, and a drag stops at the end of its group. A cross point is a 22 px cell (40 px by touch): accent when
patched, dim when patched on the side the channel does not play, a dim dot
when the I/O channel feeds or is fed by another row. A row wider than one
channel (stereo or surround) can start at any channel where it fits, odd
or even, so it has one cell per column and its patched range is one
accent cell over its columns; a click patches it from that column, or
from the last column where it fits, and a drag puts each row right after
the one before. A click patches or removes; a press and a drag down the grid
patches the rows one to one to the next channels, in one transaction. An
output patch that replaces another source names it and waits for Replace.
The prompt holds what it names, as a touch selection does: the clock's
device, each patch's source, first output and span, and the routes that
it replaces with their spans. A commit that leaves them moves the prompt on; when one of
them changes (another device, a bus of the patch or of a replaced route
that became wider, a repatch of an affected output, a source that is
gone), the prompt ends with `The patch
changed. Select again.` Replace sends on the revision that the prompt
shows.

A touch never patches by itself. The cells are 40 px, so a
finger hits one socket, and the row names are narrower; the grid shows
fewer sockets and scrolls both ways under its pinned row names and column
numbers. A drag scrolls the grid and never patches. A tap selects a cross
point (lit, with its row); a second tap on another row selects the range
from the first, as a drag does with a mouse; a tap after a range, or on
the same row, starts again. Under the grid a bar says what Apply changes
(`Apply patches In 3 to Kick`, `Apply patches Main to Out 1–2`, `Apply
patches Out 4 off`; past three, a count),
with Apply and Cancel (Esc cancels too). Apply takes the path of a click:
an output patch that replaces a source still names it and waits for
Replace. A range that does not fit from the first cross point says so,
and Apply is disabled. Mouse mode keeps its direct click and drag.

A selection names what it acts on, not a place in the grid: the
channel's source A or B, or the output source, and the I/O channel, with
the clock's device and the show revision that the bar was computed from.
Each frame that the show moved, the bar is computed again from those: when
another client moved a row, the selection follows it; when a row or a
channel is gone, or Apply would now do something else than the bar says,
the selection ends and the bar says `The patch changed. Select again.` A
switch of Source A or B, another view or screen, and Esc end it. Apply
sends its transaction on the revision of the bar, so the engine refuses it
as stale after a structural change that the bar did not show.

### Routing

The code is in `screens/routing.rs`. The routing overview is the third
view of the Patch screen, as it shows patching of a kind, and the tabs
have room for it. It fills the screen and scrolls on its own.

Over the grid, "Why is it silent?" says in words the first thing that
stops the primary selected strip's sound on its way to an output
(`routing::sound`), beside a warn dot, or where it goes beside a success
dot (`Vox: Reaches Out 1–2 through Main`). In path order: no input
patched to a channel's active source; muted, and by what (its own Mute,
a DCA, a mute group); its fader or a DCA fader at off (with no live
pre-fader send); no send; every send off or at off; a bus on its path
muted or at off; no bus on its path patched to an output. A bus's own
output and a channel's direct output count as outputs, as the DSP runs
them: the mute and the fader act on the post-fader tap, so a pre-insert
or pre-fader direct output reaches its output also while the strip is
muted or at off, and a post-fader one does not. A tie line from the
channel's input does not count: it does not pass the channel. With no strip
selected the line says to select one. It reads the show only: it cannot
hear the signal level, and it does not know whether the engine admitted
the show; its hover says so.

The grid: rows are the strips that can send, channels then buses, with
their numbers (`01`, `M1`, `B1`); columns are the buses, the number over
the name. The row and column names stay in view while the grid scrolls
both ways, and only the cells in view are drawn. A cell, 80 by 22 px:

- a send: `Pre` (info) or `Post` (dim), then its level in mono, or `Off`
  while the send is off;
- empty: an outline;
- the bus's own cell, or a send that would make a loop: hatched, and its
  hover says why.

A click on an empty cell adds the send (one `AddSend`, at the bus's
default tap and 0 dB); a press on a cell and a drag down its column adds
the sends of the empty cells of the range in one transaction. A click on
a send picks it: it has an accent ring, and the editor beside the grid
shows it. A click on a row name selects the strip, with Ctrl, Cmd and
Shift as §3.4. A hatched cell does nothing.

The editor: the send's name (`Kick to Main`), its level (a slider whose
reading takes a typed level, §3.3), On, Pre fader, the pan when the bus
is stereo, and Remove, then Confirm remove. With no send picked it says
to click one.

Under the grid, Outputs: each bus, the cue bus, each direct output in
use and each tie line, with its outputs as a chip (`Out 1–2`), or `No output` in warn. It is
read-only; "Change in the Patch matrix" opens the matrix.

## 6b. Scenes

The code is in `screens/scenes.rs`, `screens/scene_tools.rs` and
`screens/cue_lists.rs`. Scene recall stays on this screen (decision 7).

Layout. A column at the left (320 px) with the transport and the list,
and at the right the tabs of the selected scene (Scene, Scope, Tools,
Cue lists). The Scene tab is two columns of cards, as on Setup: "Store
the current mix" and the selected scene (its name, actions, notes and
lock) at the left; its ramp and its actions and messages at the right.
The list and each tab
scroll by themselves, so Go and the list stay in view, every control can
be reached, and no control is cut. A gap at the foot keeps a row that
scrolls out of view clear of the bars under the screen. Every control
is at least 48 px: buttons and tabs 52 px, rows, toggles and scope cells
48 px.

The transport. Go is the largest target of the screen: as wide as its
area, 72 px, a primary button that names what it
recalls: `Go: 12 Interval`, or the next cue with a list active, `Go: Q
12.5 Interval` (the cue's name, else the scene's). With no next scene it
says `Go`, is off, and its hover says how to choose one. Go sends what it
names: the list and the cue with a list active (`GoCue`), else the
scene's ID, so the engine recalls that cue or scene or none (`NotNext`
when it moved meanwhile, also to another cue of the same scene; the
notice says so). The Go soft key and the Mackie Play key send the same.
While a scene request of this client waits for its answer, Go is off and
says `· waiting`, so a second press cannot recall the scene after. Under
it, Previous, Next and "Undo recall" (outlined buttons). Previous and
Next move the next scene, or the next cue of the active list, with no
recall. Undo recall is on only while the engine can undo
(`ScenePointers::undo`); its hover says that values changed since the
recall go back too and that scene actions stay. It needs no second
click: a recall of the same scene does the recall again. Under them, while
a ramp runs, `Ramp · 2.4 s left` in the accent (from when this client saw
the recall or its undo commit, `Mirror::ramp_ends`), and while the host
reports a recall fault, a warn line: `Scene 12 Interval: 3 values did not
change. The notice names them.`

The list. With cue lists, a row of toggles above it says what Go follows:
`Numbers` or a list by name; a click activates it for every client and
surface (`ActivateList`). With no active list the list is in scene number
order; with one, it holds the list's cues in order, `Q 12.5 Verse` with
`Scene 3 · 2.0 s` at the right. At the left of a row, a word beside a dot
names the pointers: `Next` (accent), `Last` (success) or `Last, next`. A
locked scene's row says `Locked` before its ramp time. A click on a row
selects the scene (and the cue) for editing; it does not recall it.

The Scene tab. First the store form: the number of the new scene (one
above the highest at first; type a number between two scenes to put it
between them), the name, and Store. A number that a scene has already
turns Store off and a warn line names that scene. Then the selected
scene: its number and name (Rename edits both in place; a number that
another scene has turns Done off, with the same warn line), Recall, "Set
as next" (off when it is next; with a cue chosen in the active list, that
cue) and Duplicate (a copy, unlocked, with the first free number after
the scene), then Update and Remove, each with a second click. A locked
scene has Update and Remove off, and their hover says why. The "Ask
before recall" switch makes Recall two steps (Recall, then Confirm recall), as a
preset recall. It is on by default on a remote client and off on the
engine's own desktop screen, where the operator is at the desk; each
client keeps its own choice while it runs (it is not stored), its hover
says so, and Go never asks.
Then Notes, a text field that commits on Enter or when it loses focus, the
Locked switch, and the ramp times: chips for Cut to 10 s, and a field for
any time up to 600 s (`45 s`, `1500 ms`, `cut`; Enter sets it, and a warn
line says when it does not read). Last, "Actions and messages": what the
scene does besides its stored values, counted (`2 set actions · 1 MIDI or
OSC message`, or `No actions or messages.`), then the scene's actions in order
(`1. Mute Lead Vox`), each with Remove and a second click (`Confirm
remove`), and "Add an action…". It opens a picker under it: Clear solo,
All to A and All to B, then the target rows of the soft key editor (the
same code): the objects of the show (mute groups, DCAs, strips, the cue
bus), then the states that the picked object can be set to, each worded
as a state (`Mute Lead Vox`, `Unmute Lead Vox`, `Talkback off`, `Set Kick
source to B`); a number (a level, a pan, an FX choice) is never offered,
since a scene stores levels itself. The rows scroll, six at a time; each
is a row 48 px high. A pick adds the action, at most 8 with the messages; the
picker stays open for the next, and "Close the picker" closes it. A scene
never toggles: a second recall gives the same show. A line says that the
set actions commit with the recall, at its start, on the engine in
control, and that Undo recall does not take them back; only the MIDI and
OSC messages go after the recall. Lock, mix and spill are keys of a surface
and are not offered. A scene holds one action for each target: a pick
for a target that the scene sets already takes the place of that action.

Under them, "MIDI and OSC after recall": each message in words (`MIDI to
Lights: ch 1 program 12`, `OSC to Video: /cue/12/go 1`) with "Send now"
and Remove (a second click confirms); a MIDI message to an output that is
not there now says `· not connected now` in warn. Then a short form: MIDI
or OSC; for MIDI the output, a toggle for each MIDI output of the host
settings that is there now (the form reads the settings once, as Setup
does), and one for each output that a scene of the show sends to but
that is not there now, which says `not connected now` in warn and stays
selectable; `Channel 1-16`; Program change, Control change or Note on;
and its numbers, `Program 0-127`, `Controller 0-127` and `Value 0-127`,
or `Note 0-127` and `Velocity 1-127`. Each number is a number field
(− value +, §3.3): a tap on the value opens the number pad, which
refuses a number outside its range. For OSC a
target (a toggle each), the address and the arguments (words apart by
spaces: a whole number, a number with a point, else a string). "Send now"
tries the form's message; Add puts it on the scene. A line says what the
form still needs. "Send now" answers on the banner: `Sent MIDI to
Lights: …`, or why not (`the port is not open`). Then the OSC targets of
the show: each as `Video: 10.0.0.9 port 53000` with Remove (off while a
scene sends to it), and Name, IP address, Port and "Add target". A
message that did not go after a recall shows under Go (`Scene 12 Verse:
not sent: MIDI to Lights: the port is not open.`) and in the recall
notice; the recall still applies.

The Scope tab shows the selected scene's scope or the recall safes
(`Scene scope`, `Recall safes`), with a legend under the switch. The
recall safes say that a recall-safe member of a gang stays out of
recalls and scene actions while its gang mates move. The grid
scrolls both ways in its own area: the strip names stay pinned at the
left, and the group columns (80 px) scroll across. Its Preamps column
(the gain and pad of every preamp) has a mark only in the "Every strip"
row, as Groups. A new show's safes hold Preamps, so the "Every strip"
Preamps mark of the safes is on until the operator turns it off. The
Names column (name and colour) and the Members column (DCA and mute
groups) are groups of each strip, as Fader. They are off in a new scene
and in every scene from before them. The hover of each "Every strip" mark
says what its group holds; the Members hover says that a strip that
changes group moves to its new level over the ramp. In the safes, a Names
or Members mark keeps that strip's name or groups. The scene detail counts
what the scene stores: `120 stored values · 8 names · groups of 8
strips`.

What a scene stores (architecture §6, "What a scene stores"): a scene
stores only the groups that were in its scope at Store, Update or Capture,
so a group that the scope gains later recalls nothing until it is stored.
For a scene, each cell shows one of four states, each by shape and in its
accessible name and hover, not by colour alone:

- recalls (in scope, stored): a filled box, or an outlined box with a bar
  when on through Every strip;
- in scope, nothing stored: an outlined warn box with a diagonal; its
  hover says that it recalls nothing until Capture or Update stores it;
- stored, not recalled (kept): an outlined box with a dot;
- off: an outlined box.

A note above the grid says the rule. Capture stores the current values of
one part and keeps every other stored value (`SceneRequest::Capture` into
this scene alone): a Capture button under each group column header (the
group of every strip that the scope holds it for) and at the end of each
strip row (each group of the row in scope). A first click arms it and
shows `Confirm`; the second captures. A locked scene shows no Capture.
Update keeps its meaning: it stores every group of the scope again. A
strip cell under an "Every strip" mark takes that strip out on a click,
and the group then lists every other strip, so strips added later do not
get it; a strip added after a store shows as in scope with nothing stored
until it is captured. A click on a strip's name turns every group of its
row on, or off when all are on. For a locked scene, a line says that the
scope is locked, and the grid does not react and gives the reason on
hover. Under the grid, each FX rule is a row: the FX as `Kick · Insert 2
· Compressor` (a plug-in's own name), what it does (`Safe`, `Not safe`,
`Recalled`, `In scope, nothing stored`, `Not recalled`) and "Remove rule".
The insert menu adds rules.

The Tools tab. "Scenes to change": All scenes, Numbers (from and to), or
Picked (a row per scene; a locked scene says `Locked` and cannot be
picked). Then two tools, each with a line that names how many scenes
change and which locked scenes it skips (`Changes 24 scenes, skips 2
locked: 5 Intro, 9 Speech.`), and a second click that says it again
(`Update 24 scenes`, then `Confirm: update 24 scenes`), as there is no
undo of it. A sent tool says `Copying…` or `Updating…` (off) until the
engine answers; then the banner says what it did (`Updated 24 scenes,
skips 2 locked: …`) or why it did not (the refusal, `Not applied` when a
scene changed meanwhile). No tool reports a result when its request goes:

- Copy scope: the selected scene's scope to those scenes; their stored
  values stay.
- Update across scenes: the groups (a toggle each), the strips (Every
  strip, or picked strips), and the values: "As they are now", or
  "Relative to 3 Verse" (the selected scene), where each fader, send
  level and DCA fader that a scene stores moves by its change since that
  scene, in dB, and nothing else changes. While the engine writes the
  scenes on its storage thread, the tool says `Updating…` and `Writing the
  scenes…`. One FX goes into scenes from its insert menu (§5.3), on the same
  request.

The Cue lists tab: the lists (name, `4 cues · Active`), "New cue list",
and the editor of the list that the operator picks: its name (a field
that commits on Enter or when it loses focus), Active (the same as the
toggle above the list), "Add scene 3 Verse" (the selected scene, at the
end; a scene can be in a list more than once), and "Remove list" with a
second click. Each cue is a row of fixed columns, so each control stays
in its place whatever the names: its place, a number field (`12.5`, free
text), a name field (its hint is the scene's name), the scene (cut with
an ellipsis), Up, Down and Remove with a second click (`Confirm
remove`). On a narrow screen the rows scroll across. Up and Down move a
cue by touch as by mouse; "Move to…" opens a line under the row, `Move
cue 5 to place [12] of 30`, Move (or Enter) and Cancel, for a long list. Each change is
one `PutCueList` edit.

## 6c. Recorder

The code is in `screens/recorder.rs`. The screen shows the state that the
engine's host sends (architecture §8.11); without it, "This engine has no
recorder." Two columns of cards, as on Setup: "Recorder" (with the
virtual soundcheck under it) and "Player" (with its files, each with its
detail on a line under its name). A line of the host's last failure or
refusal, in warn, comes first in the Recorder card.

**Recorder.** `Stopped`, or a fault dot and `Recording 0:12:34` in the
fault colour with the file, the track count and the format; while frames
were lost, a warn line gives the time lost. Under it a level meter, one
column per track. Then the free time: while a take runs, for that take
as the engine reports it, the same on every client: `Free: 24:46:16 left
for this take (32 tracks, 24-bit)`; else for this client's next take:
`Free: 41:12:08 at 2 tracks, 24-bit`. The next take's choice shows only
while no take runs: Tracks `Rec 1–2` or `Rec 1–N (patched)`, the highest
recorder track that the patch feeds (offered while it is above 2), and
Format `24-bit` or `32-bit float`. Record
takes two clicks (Record, then Confirm record), and so does Stop (Stop,
then Confirm stop), so one touch cannot start or end a take; Esc disarms.
Record is off with less than 1 GiB free, and a warn line says so. A dim
line names what feeds the first three recorder ranges (`Rec 1–2: Main`)
and how many more the Patch screen lists, or says how to patch one. When
an
engine session restart stopped the recording, a warn banner under the
top bar, on every screen, names the gap: `about 2.4 s is not recorded
between take-004.wav and take-004-2.wav`, or that the recording stopped;
it stays until the next Record.

**Player.** With a file: `Playing` (success dot) or `Paused`, the file,
`0:01:02 / 0:03:12` and the tracks; a position bar, where a click or a
touch locates; Play or Pause, To start, −10 s, +10 s, Loop and Unload,
each a button that the keyboard reaches; a warn line with the underruns;
a level meter; and a dim line that says to patch Play 1–N to source B.
Then Files with Refresh (reads the folder again) and Upload…, and one
row per file with tracks, its rate, `FLAC` for a FLAC file, format, size
and length; a file at another rate than the engine says `resampled to
48 kHz`, and a take that lost frames says `0.4 s lost: the disk did not
keep up`. Load puts it in the player, paused at its start; a click on
the row does the same. A file with more tracks than the player has Load
off and says why. Upload… takes WAV and FLAC files at any rate from 8 to
384 kHz. Each row has Load,
Download, Rename (a text field with Apply and Cancel; Enter applies) and
Delete, then Confirm delete; Rename and Delete are off for the file in
the player and the file that records, and Download for the file that
records. One transfer runs at a time: a line names it with its percent,
a bar and Cancel, on any screen it goes on; then its result. The desktop
app writes a download to the chosen file part by part, so any size goes.
A browser holds a download in memory: a line under Files says it takes
files up to 512 MiB, and Download is off for a larger file, with a hover
that says to use the desktop app, SSH or a USB drive. An app without
transfers says once that files move over SSH or a USB drive; the foot of
the screen names the recordings folder.

With Loop on, the player plays the file again from its start at its end,
with no gap, also when Loop came on after its reader read the whole file
ahead; when it came on in the file's last block, the file starts again
with the 5 ms fade.

In the Patch pickers and the pickers of the talkback input and a cue
bus's external input, the virtual channels follow the clock's channels:
inputs `Play 1` to `Play 64`, outputs `Rec 1` to `Rec 64`. Every label of
an I/O channel names them so.

## 7. Not done

- A streamed picture of a macOS editor that the window server does not
  picture either: it opens on the engine's screen. Floating editor windows
  inside the UI: the editor is docked in the plug-in page.
- Presets inside the show, and a preset browser screen of its own.
- One shared token crate for Lambda and Superposition. Until then, a change
  to Superposition's tokens is copied here.
- Undo, and Copy and Paste through the system clipboard.
- A momentary talkback soft key (a soft key's toggle can target the
  talkback switch, but it latches), and soft keys on MIDI controllers (the
  MIDI map binds the same actions).
- A keyboard map of the operator's own.
- Remote preamps: identify, a link of two preamps stored in the show,
  and the two
  values (analogue gain and digital compensation) that gain compensation
  will show (architecture §10).
- Gangs stored in the show (the selection of many is UI state), and
  ganged pan, Pre and inserts.
- A drag of an FX between strips on the strip page (the mixer has it), a
  drop that shifts the inserts after it, and the disabled head of the
  plug-in page.
