# Lambda UI design

Status: implemented 6 November 2026; mix mode (§4.1), the verbs (§3.1),
names, the layer drag and the effect views (§5.1) 9 November 2026; the
Meters screen, the clip latch and the cue and output meters (§5a), DCA and
mute groups (§4.2), the cue monitor controls (§4), the preset library
(§5.2), Go, Undo recall, scene notes and the scene lock (§6b), and soft
keys, the keyboard map, typed values (§3.2, §3.3) and the DCA spill (§4.3)
10 November 2026; the selection of many strips (§3.4) and the routing
overview (§6a) 10 November 2026; the insert menu, the IN button and the
drag of an FX (§5.3) 10 November 2026. It
replaces the Quanta Bench style (one monospace face, hairline columns,
inverted selection). The style is
Superposition's (`../superposition/docs/ui-design.md`), after T3 Code's
dark theme. The layout of the strip page follows the processing view of a
console such as the A&H Avantis.

The code is in `crates/lambda-ui/src/`: `theme/` (tokens, fonts, painted
primitives), `app.rs` (top bar, banners, name bar), and `screens/`.

## 1. Decisions

1. One style with Superposition. The colours are those of
   `sp-ui::design::tokens`, one to one.
2. Near-black surfaces, cards with hairline borders and 10 px corners, one
   blue accent for selection and primary actions. Inter for text, IBM Plex
   Mono for levels, routes, counts and key hints. Sentence case.
3. A state is a word beside a dot, never colour alone: Ready (success),
   Bypassed, Disabled and Not running (faint), Waiting and Connecting
   (warn), Rejected and Missing (fault).
4. The strip names live in the name bar at the bottom of every screen, not
   on the mixer columns.
5. Every strip shows eight insert slots, so the columns have one rhythm:
   every channel and every bus has eight insert positions
   (`STRIP_INSERTS`).
6. As on a console, the mixer shows one layer of strips at a time, chosen
   on the layer rail. The operator makes the layers and puts any strip on
   any column. A layer has no name: it is called by its place, `A`, `B`,
   `C` and on (`AA` after `Z`). The layers and the layer size (8, 12 or 16 columns) are in
   the show (`Layers`, show key 16), so every UI on the engine sees them.
   Which layer shows, and edit mode, are UI state.
7. Scene recall stays on the Scenes screen.
8. Only meters move. Hover and popover fades are off.

## 2. Tokens

`theme/mod.rs` is the only source of colours, sizes, radii and fonts. Its
test checks that every text pairing that the UI draws meets WCAG AA. Dim
text is not drawn on the hover fill or the grey chip fill, where it fails.

Radii: 4 px chips and tracks, 6 px controls and slots, 8 px name tiles and
tabs, 10 px cards, banners and popovers.

Type (12 px text on a 16 px line):

| Role | Face | Size | Use |
| --- | --- | --- | --- |
| Body | Inter 400 | 12 | most text |
| Strong | Inter 600 | 12 | strip, bus and FX names |
| Title | Inter 600 | 13 | card, section and popover titles |
| Label | Inter 400 | 11 | captions, slot names |
| Wordmark | Inter 600 | 14 | the wordmark, the strip page name |
| Mono | Plex Mono 400 | 11 | levels, routes, counts, readouts |
| MonoSmall | Plex Mono 400 | 10 | fader and meter scales, slot numbers |

Heights: top bar 52 px, banner 42 px (a 36 px card), name bar 64 px, the
soft key bar 52 px (keys 40 px), the Go button 44 px, buttons and tabs 26
px, toggles, pickers and rows 22 px, chips 18 px.

## 3. Frame

Top bar, left to right: `λ Lambda`, the show name with its channel and bus
counts, the screen tabs, the verbs Copy, Paste and Reset with the armed
verb and the clipboard in words (§3.1), "Soft keys…" while the show has no
soft key (§3.2), while more than one strip is selected, the count (§3.4),
while a mix or a group mix is active, the mix state (§4.1, §4.2), while a
spill is on, the spill state (§4.3), and while the generator or talkback
is on, its state with Turn off (§4.4).
At the right: the engine readouts in mono (DSP,
misses, underruns, a waiting transaction, rate, block, latency, workers),
then the engine pill (`PC · Online`, `Connecting`, `Offline`). Readouts
that do not fit are left out whole, from the end.

Banners sit under the top bar, one per notice: a rounded card in the tint
of its level, the title in the level colour, the message, and its actions
at the right. A line of the UI itself, such as what a paste did, uses the
same banner as the engine's notice and replaces it: the title is the verb,
in the info colour, or in the warn colour when the UI refused. It stays
until Dismiss, Esc or the next notice.

Esc does the first of these that applies: it cancels a typed value
(§3.3), closes the overlay, cancels a rename in place, disarms a two-step
action, disarms the verb, ends the spill, keeps only the primary of a
selection of many (§3.4), ends the mix, or dismisses the notice.

The name bar sits at the bottom of every screen. Each strip has a 112 px
tile in the mixer's layer: the strip colour as a top bar and a faint wash,
the number in mono, the name, the post-fader level (in its place, `Clip`
beside a fault dot while the strip's clip latch is set; a click on it
clears it, §5a), and flags: `M` (warn)
when muted, `Muted · Band` (warn, a tile 96 px wide or more) when a DCA or
mute group mutes it, `PFL` or `AFL` (info) when soloed, a fault dot when a
rejection names it. A tile 96 px wide or more has a `Mix` chip at the right of its
name, which makes the strip the active mix (§4.1). The tiles line up with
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
- All channels to source A, or to source B (the virtual soundcheck switch
  of the Patch screen, §6a).

The soft key bar sits over the name bar on every screen, while the show
has a key. At its left, over the layer rail, "Soft keys…" opens the
editor; the keys follow from the first column, in order, each at most a
column (112 px) wide, so the bar does not move the columns or the name
bar. A key has its colour as a top bar, its name (its label, or one made
from its action: `Band`, `Kick mute`, `Go`, `Recall 12`, `Mix Mon`,
`Spill Drums`, `All to B`) with its keyboard key at the right (`F1`,
`⇧F1`), and under it its state in words:

- A toggle: `On` or `Off` beside a dot. While on, the key fills with the
  warn tint (a mute, a DCA mute, a mute group) or the info tint.
- A fixed value: `Set` while the target holds the value, else `Not set`.
- Go: the next scene, `12 Interval`; with no next scene it says so and is
  off. Next and Previous: `Next: 12 Interval`. Undo recall: `Can undo`, or
  `Nothing to undo` and off.
- A recall: the scene's name, or `Last` (success) after it was recalled.
- Clear solo: `Solo · 2`, or `No solo` and off.
- Mix, Spill and All to A or B: `On` while active (Mix and Spill in the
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
| Up, Down | Move the selected column's fader by 0.5 dB |
| Shift + Up, Down | Move it by 0.1 dB |
| M | Mute or unmute the selected strip |
| Left, Right | Select the previous or next strip of the shown layer (with none on the layer, the last or the first) |
| Page Up, Page Down | Show the previous or next layer, or page of a spill |
| Ctrl-click or Cmd-click | On a name tile, a column's free space or a routing row name: add the strip or group to the selection, or remove it (§3.4) |
| Shift-click | The same places: select the range from the primary strip (§3.4) |
| Esc | The first that applies of the Esc order (§3) |
| Enter | In a typed value: set it |

Up and Down act on what the selected column's fader is bound to: the
strip's fader, or in a mix the send that the fader shows (a first move
adds a missing send, as a drag does). In a group mix, and for a strip out
of the mix, they do nothing. Down past -80 dB goes to Off; Up from Off
goes to -80 dB. The keys act on every screen, also where the column does
not show.

Up, Down and M act on every selected strip when more than one is
selected (§3.4).

Space does nothing: a stray press must not change the show.

In a browser (`apps/lambda-web`), the browser can keep some function keys
for itself: F5 reloads the page, F11 is full screen and F12 opens the
developer tools, and Shift with them can do the same. Every soft key is on
the bar, so the pointer reaches each one.

A double-click on a fader's level (a strip, send, DCA or cue column) or on
a slider's reading opens a small text field in its place, with the
reading as the hint. The operator types a number; the unit is optional
(`-6`, `-6 dB`; `2k` or `2 kHz` for hertz; `1.5 s` for milliseconds; a
delay in its shown unit, so `12` is 12 m when the delay shows metres),
`L30`, `C` or `R30` for pan, and `off` or `-inf` for the bottom of a
fader. Enter sets it, in the control's range, as the same parameter set
as a drag; Esc or a click elsewhere closes the field with no change. A
double-click on the fader's track sets the fader to 0 dB, as Ctrl-click
or Cmd-click does. A send that does not exist yet does not react to it.

### 3.4 Selection of many strips

`View::selected` is the primary strip: the strip page, the effect views,
the keys and the routing view's "Why is it silent?" use it, as with one
selection. Left and Right, the strip page's previous and next, and a click
on the Meters screen select one strip alone. `View::extra` holds the other selected strips and groups.
The selection is UI state for the session; the show keeps no gangs.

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
- PFL and AFL on a column: every selected strip takes the new solo state.
  In the exclusive solo mode a solo that turns on goes to the pressed
  strip alone, because that mode keeps one solo.
- In a mix, the send level on the fader (as above) and the send's On: each
  selected column's send in this mix. The first move adds every missing
  send in one transaction, at its bus's default tap; each has a draft
  until the show holds it (`View::gang_drafts`, as §4.1).
- Paste and Reset on a selected strip's name tile act on every selected
  strip in one action: one transaction and one batch of sets. A strip that
  the copy does not fit refuses the whole paste.

Nothing else gangs: pan, Pre, Remove, inserts, names and the patch act on
their own strip. The strip page's output card, soft keys and MIDI act on
their own target.

## 4. Mixer

The layer rail at the left (72 px) has a button per layer, by letter; the
shown layer is accent. At its foot: Edit, which turns on edit mode, and
Size, which picks 8, 12 or 16 columns. In edit mode the rail adds "+ New"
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
dashed. The main buses and the cue column stay at the right, after a
divider; a layer may also hold a main bus. Over them, "+ Add bus" is always
there, and under it "+ DCA" and "+ Mute group", which add one group each
with the next free name (`DCA 1`, `Mute 1`). The cue column has the solo
state, "When no solo" and the idle source, Clear solo (one `ClearSolo`
request), "One solo" (the exclusive solo mode: a new solo clears the
others; off, solos add up), Dim and Mono, "Monitor…" (a popover with the
dim level, −40 to 0 dB, and the PFL trim, −24 to 0 dB), Talk, "Talkback…"
and "Generator…" (§4.4), "Clear clips" (it
clears every clip latch, §5a), then the cue level. When the engine sends the cue meter, the level has the cue
bus meter beside it (left and right, after the cue level), with its clip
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

A strip that a DCA or mute group mutes says so on the line over its
fader: `Muted · Band` beside a warn dot, with every such group's name. Its
own Mute stays as it is: the two are apart.

A column is a card, 112 px in the main section. Top to bottom: the colour
rail; the input chip (`In 3`, or `No input` in warn; a click opens the
input picker) and the source side; the input meter, with the preamp gain
at its right in dB (`39.6`, faint while the device is offline) only where
the input has a remote preamp; on a main bus that the
show meters (§5a, Loudness), one line with the short-term loudness
(`S -23.4`, LUFS, in mono 10 px) and, for a stereo bus, a correlation bar
from -1 to +1 (the warn colour under 0); eight insert slots;
Mute; PFL and AFL; Mix; pan; the fader with its post-fader meter and
scales; `fader` and the level, or `Rejected`. A double-click on the level
types one (§3.3). Every selected strip has the accent ring (§3.4). The
keyboard's fader and mute keys act on the primary, and on the other
selected strips with it; Left and Right select one strip, as a click
does. A click on the card's free space selects it; a double-click
opens it. Over the fader, a line holds the clip latch: `Clip` beside a
fault dot at the right, over the meter, while it is set; a click on it
clears that strip (§5a). A column narrower than 96 px (16 columns on a
laptop) puts PFL and AFL on a row each, leaves out the fader and meter scales and the pan
reading, and shortens "No input" to "None" and "+ Add FX" to "+ FX".

An insert slot shows its number, the FX name, and at the right the gain
reduction or a state dot. A slot 120 px wide or more with an EQ, graphic
EQ or dynamics FX (not the transient shaper) also draws the FX's small
curve, 28 px wide, before the reading: the response, or the transfer
curve (§5.1). It is dim, and faint when the FX is not ready. The first empty slot says "+ Add FX". A click on
a filled slot opens it on the strip page; a click on an empty one opens the
FX picker. A placeholder's name is faint and its words show on hover. A
disabled FX's slot has a faint dashed outline; a recall-safe FX has an `S`
chip before its dot. A secondary click or a long press opens the insert
menu, and a filled slot drags onto a slot of another column (§5.3). A slot
is 19 px high, so it has no IN button: its menu has Bypass.
The FX picker lists the kinds that the engine runs by family, in two
columns, each family under its name: EQ, Graphic EQ, Dynamics,
Multiband, Reverb and delay, Modulation and pitch, Tone and colour,
Plug-in. At its foot, "From library…" opens the FX presets (§5.2).

### 4.1 Mix mode

As the Mix key of a console: Mix on a bus puts the sends to that bus on the
faders; Mix on a channel puts that channel's sends on the bus faders. Mix
is on every column (an accent toggle under PFL and AFL), on the name tiles
and on the strip page of a bus. One mix is active at a time. It is UI state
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
  of B's colour: On and Pre, Remove (two steps: Remove, then Confirm), the
  send pan when B is stereo or LCR (LCR adds its centre share), the
  surround controls when B is a surround bus (below, §5), and the send
  level on the fader, with its
  thumb in B's colour. The footer says `send`. The strip's own meter, Mute,
  PFL, AFL and Mix stay and act on the strip.
- A bus that B feeds, through any chain of sends, cannot send to B: a send
  back would make a loop. Its column is dim, has no pan and no fader, and
  says `No send`; the hover says why.

A strip with no send to B has the same controls, off, and the fader is an
outline at the bottom; the footer says `no send`. The first move of that
fader adds the send (`AddSend`, at B's preset tap, at the level of the
move) in one transaction, and a click adds nothing. Until the show holds
the send, a draft (`View::send_draft`) keeps the level of the latest move,
and no other move adds it again; the mirror counts a transaction as in
flight until its delta comes, also after the engine accepts it. When the
send arrives, the UI sets it to the draft's level. A refusal shows as any
rejected transaction does, and the draft goes when the pointer is up.

While channel C is the active mix, each bus column shows C's send to that
bus, with the same controls and rules; C keeps its own fader, and the other
channel columns are dim.

In the name bar, the active mix's tile has a 2 px ring in its colour and a
filled `Mix` chip. While a mix is active, the other tiles show their send
in place of the level meter: a `Pre` (info) or `Post` chip and the level
(or `Send off`), or `No send` in dim. A strip that cannot send shows
nothing there.

A narrow column (under 96 px) keeps On and Pre, on a row each, and leaves
out Remove and the `send` word; remove a send there on the strip page or on
the bus page. A tile under 96 px leaves out its `Mix` chip; the column's
Mix stays.

### 4.2 DCA and mute groups

A DCA group and a mute group are columns of their own kind. They can sit
on any layer column (the column picker lists them under Groups, with Add
DCA and Add mute group, which add the group on that column in one
transaction), and the automatic layers show them after the buses when the
show has any, without an Add column. Their numbers are `D1` on for DCAs
and `MG1` on for mute groups.

- A DCA column: the colour rail, the name, `DCA` and the member count,
  Mute, Mix and Spill (§4.3) on one row, Settings…, and the fader with
  `fader` and the level. It has no meter.
- A mute group column: the warn rail, the name, `Mute group` and the
  member count, one large On switch, Mix and Settings….
- Settings… opens the group's settings: Rename, the colour (a DCA), and
  Remove, then Confirm remove. The members stay.
- Ctrl-click, Cmd-click or Shift-click on a group column's free space or
  its tile adds it to the selection (§3.4): its Mute (or On) and a DCA's
  fader then gang with the selected strips.
- The name tile of a group has its number, name and colour, a `Mix` chip,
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

Talk on the cue column is on while the pointer holds it: the press turns
talkback on, the release turns it off. A Shift-click latches it; a click
on a latched Talk releases it. Lit, it fills with the warn tint. It is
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
A test tone is never on without a word on the screen. As for every top
bar action, a click outside an open popover first closes it.

## 5. Strip page

The header: the colour, the number, the name, chips for width and input
(and `Rejected`), then at the right previous, next (both keep the
selected insert position, §5.3),
"Library…" (the strip library, §5.2) and "Strip settings…". A click on the name edits it in place: Enter renames
the strip, Esc or a click elsewhere cancels. The settings popover holds the
name, the colour, Move left and right, Width, "Save inserts as template…"
(a channel), "Library…" and "Save strip as preset…" (§5.2), "Name
strips…" and Remove.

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

Then, on a channel, the preamp part (`screens/preamp.rs`; architecture
§8.10). It shows the remote preamp of the input of the active source (A
or B, the one in use; a stereo channel, its first input): the host report
says which inputs each known target feeds, a driver preamp's link names
them too, and the show holds at most one preamp per target. With none it
reads "Preamp  Digital trim only". A driver preamp that the host does not
report stays in the show and reads why, in warn, after its name
(`ah-dt · 1234 · In 3`, or with the driver's title once the driver is
installed): "Driver ah-dt is not installed", "Driver ah-dt is off" (also
when its package changed), "Driver ah-dt cannot run here", "Driver ah-dt
is starting", "Driver ah-dt has stopped", or, while it runs, "Driver ah-dt
does not find 1234" (the device ID: the show holds no device name). Under
it the show's values in words, faint (`gain 40.0 dB, pad out, 48 V off`),
the trim, and a note that the show keeps the preamp. Else a
title row (`Preamp`, the target's name, `Offline` in warn or `Read-only`
in dim, and `Shared: this input feeds 2 channels` when more than one
channel uses the input), then Gain with − and + in the device's steps and
the reading (`39.6 dB`), Pad, 48V, and HPF with − and + and the
frequency while it is on. The values are the device's true values from
the host report; a device may clamp what the show holds, and a gain that is
not one of the offered steps shows as the box reports it (`40.3 dB`). A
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
`SetPreamp` edit.

The block row follows the signal: the input block (trim, polarity and
alignment of a channel; preset, inputs and the count of sources of a bus),
then the
eight insert blocks. An insert block shows the FX name and its gain
reduction or state. A block 72 px wide inside or more with an EQ, graphic
EQ or dynamics FX draws its small curve between the position and a last
row of the name and the reading (`GR 3.2`); only an FX that is Ready has
the curve, so every other state keeps its word. Empty positions are
dashed. An insert block with an FX has the IN button, the insert menu and
the drag (§5.3).

The selected block opens in a popout under the row, with a caret that
points at it. `View::insert` selects the block: `None` is the input. The
input popout of a channel has the source, trim, polarity, the delay unit
and alignment; a stereo channel also has its stereo mode (L/R, R/L, Mono,
L/L, R/R, M/S, one lit) and its width (0 to 100 %), between polarity and
the delay unit, as in the signal. A mono channel shows neither. The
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

**Object** (`screens/object.rs`), on a channel, under its sends in the
Sends card: the channel's direct outputs (`Direct out, post-fader: Out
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
an ellipsis. A plug-in's page (`screens/plugin.rs`) has, in order:

- the plug-in's name, then vendor, version and platform in the dim token;
- when the engine shows editors on its screen (`EditorMode::Screen`,
  macOS) and the plug-in has one, "Open editor" (the primary button of the
  page); while the window is open, "Show editor" (to the front) and "Close
  editor" beside it; a failed open's reason in the warning token; when the
  UI is not the engine's own (`EngineLink::is_local` is false), one dim
  line: "The window opens on the engine's screen." A double-click on a
  plug-in's insert tile or block opens the window too. With no editor,
  there is no button: the page is the way to work. When the engine streams
  editors, the page is the streamed editor page below instead;
- the touch-and-slide fader (below), when the engine shows editors on its
  screen, at the top of the parameter list;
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

**Streamed editor** (`EditorMode::Stream`, Linux; `screens/plugin/editor.rs`).
When the plug-in has an editor, the page head has the two-way tabs
"Editor | Parameters" and the editor buttons: "Open editor" while the
window is closed (also "Opening editor…", not active, while it opens),
"Take over" while it is open and another client holds it, and "Close
editor", which closes it for every client. The Parameters tab is the page
above (reserve, latency, Store state, the rows). The Editor tab:

- *Open*: the plug-in's own window, docked and centred in the page. One
  window pixel is `floor(pixels per point)` screen pixels, at least 1, so
  the picture stays sharp: at 1:1 on a normal display, at 2:1 on a 2× one
  (nearest filtering); a page that is too narrow or short scales it down
  to fit (linear filtering), never up past that. Pop-ups (menus,
  drop-downs) draw over it at their place, at the same scale, and may reach
  past it. Under it, the touch-and-slide fader. While another client holds
  the editor, a dim line says so and the picture takes no input.
- *Opening*: "Opening the plug-in's window…"; *Closed*: one dim line;
  *Failed*: the reason in the warning token, then the parameter rows.
- Input, while this client holds the editor: the pointer and the wheel go
  to the plug-in while the pointer is over the picture or a pop-up (or a
  drag that started there goes on, also outside); the wheel then does not
  scroll the page. A click on the picture gives it the keys: keys and
  typed text go to the plug-in (Tab and the arrows too), Lambda's own
  shortcuts do not fire, and Esc only takes the keys back, as a click
  elsewhere does. Shift, Ctrl and Alt follow. Touch works as a pointer.
- Leaving the page, or the Parameters tab, stops the picture; the window
  stays open. The insert popout and the FX overlay both show the editor,
  as both show the plug-in page.

**Touch and slide** (after the Waves eMotion LV1 mixer). One large
horizontal fader, the full width of the page, for the parameter that the
operator touched last: in the plug-in's window (the engine's
`PluginLive::touched`) or on a slider of the parameter rows, whichever came
last. It shows the parameter's name at the left and the plug-in's text with
the unit at the right. A drag moves the value relative to where it is: at
full speed near the fader, slower as the finger moves above or below it (a
tenth at 120 points away), and a tenth with Shift. A stepped parameter
snaps to its steps; an on/off parameter is a large toggle that reads the
plug-in's text. Before anything is touched it reads: "Touch a control in
the plug-in's window: it comes here for fine control." A write is a normal
parameter set.

At the right: the sends card (on, pre fader, remove, level and pan of each
send, the surround controls of a send to an LCR or surround bus, and Add
send) and the output card (pan, fader and meter, Mute, PFL,
AFL).

### 5.1 Effect views

The code is in `screens/fx.rs` and `screens/fx/`. The insert popout shows
one view for each family of FX kinds. `FxKind::family` in `lambda-dsp` is
the one source of the families; the FX picker and the add-bus form use it
too.

| Family | Kinds | View |
| --- | --- | --- |
| EQ | EQ band, HP/LP filter, 4-band EQ, 8-band EQ, console EQ, dynamic EQ | Response with band handles, analyser |
| Graphic EQ | Graphic EQ | Fader bank under the response, analyser |
| Dynamics | Compressor, gate, expander, dual-threshold expander, de-esser, character compressor, transient shaper, limiter | Transfer curve and meters; the transient shaper has meters only |
| Multiband | Multiband compressor | Band map, the selected band's transfer curve |
| Reverb and delay | Reverb, gated reverb, delay | Grouped controls |
| Modulation and pitch | Chorus, flanger, phaser, pitch shifter, rotary speaker | Grouped controls |
| Tone and colour | Tone + saturation, bass enhancer | Grouped controls |
| Plug-in | Plug-in | The plug-in page (§5) |

Every view starts with one row: Bypass, Disable (one `SetFxDisabled`
transaction), Mix (for a kind with a
`mix_percent` parameter, a one-row slider, so the mix is in the same place
in every view), Library (the presets of the kind, §5.2) and Remove (two
steps). Over that row, the view of a disabled built-in FX says
`Disabled: it uses no DSP and adds no latency.` with Enable; a refusal
shows on the banner. A plug-in's page and a placeholder have the same row; Library
needs the link and a kind that the engine runs. Then the meter rows, 480 px at
most: Input and Output (the peaks before and after the insert, one bar per
channel) when the engine sends detail meters, and Gain reduction for a
kind that reports it.

What a graph does not drag is a labelled control under it: the whole
kind's controls first, then each parameter group under its title (`Key
filter`, `Voice A`, `Horn`), choices first. Under a title a name leaves
out the group's name: `Band 2 frequency` reads `Frequency`. Controls act
as the sliders do: drag (Shift: finely), Ctrl-click or Cmd-click resets,
a double-click on the reading types a value (§3.3).
A handle or a fader sends the same parameter set as its control. A drag in
progress, of a handle or a control, shows over the show's value and the
curve follows it; else the view follows the show, so a change from another
client shows. A placeholder shows the grouped controls read-only.

Graphs have the base fill, a hairline border and grid, and labels in mono
10 px in the dim colour. The frequency axis is logarithmic, 20 Hz to
20 kHz, with lines at 50, 100, 200, 500, 1k, 2k, 5k and 10k. The main curve
is 2 px in the text colour, dim when bypassed. A handle is a 7 px circle
with its number or letter: a text ring, the accent fill when its band is
selected, faint when its band is out (off, or its frequency choice is Off)
or the view is read-only. The curves come from the kernels (`Response`,
`Transfer`) and are computed only when a value changes; only the meters,
the detector dot and the analyser move.

- **EQ.** Gain axis ±24 dB, lines every 6 dB, the graph as wide as the
  popout and 160 to 260 px tall. Each band's own curve is faint under the
  whole response; the selected band's is accent. A band's handle sits at
  its frequency and gain (a band with no gain sits on its curve). Drag:
  across is the frequency, up and down the gain; a high-pass moves across
  only. A choice of frequencies (the console EQ) takes the choice nearest
  the drag. The wheel over a handle, or an Alt drag up and down, sets the
  Q. Ctrl-click or Cmd-click on a handle resets its frequency and gain. A
  click selects the band. Tabs name the bands (`Band 1`, or the console
  EQ's `High-pass`, `Low`, `Mid`, `High`); under them the selected band's
  controls, then `All bands` (drive, output). The dynamic EQ adds its
  full-range response as a dim line and each band's gain change as a warn
  bar from its handle.
- **Analyser.** Behind the EQ and graphic EQ curves: the spectrum of the
  FX's strip at the pre-fader tap (after the inserts), 61 bars from -90 dB
  in the segment-off grey. A refused tap shows `Analyser busy` at the top
  right, in the dim colour.
- **Dynamics.** The transfer graph is 240 px square, -90 to +10 dBFS on
  both axes, lines every 20 dB and a dashed unity line. Beside it (under it
  when the popout is narrower than 544 px): the meter rows, Detector (the
  detector level in dBFS), and for the gate `Gate` with `Open` (success
  dot) or `Closed` (faint dot); for the limiter, `True peak` (or
  `Detected peak` in sample mode), the largest level that its gain
  computer read, in dBFS. The limiter's `Detect` choice (Sample, True
  peak) is with its other controls. Handles: `T` on the threshold drags across
  (the dual-threshold expander has `U` and `L`). A kind with one threshold
  has a depth handle between the threshold and the end that the curve
  moves: `R` for the ratio or range, `A` for the de-esser's amount; drag
  down is deeper. The detector level is a dot on the curve; with a
  side-chain key it reads the key.
- **Key** (a kind that takes a side-chain key: compressor, gate,
  expander, dual-threshold expander, character compressor). A row under
  the graph: `Key`, a 200 px picker with the source in words (`Self`, or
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
- **Graphic EQ.** `Flat`, then `Confirm flat: all bands to 0 dB`, sets
  the 31 bands in one request; Esc disarms. The bank fills the popout
  width with 18 to 36 px per band and scrolls across when 18 px do not fit
  (a popout under 558 px). Its gain axis is ±15 dB. A fader drags up and
  down; Ctrl-click or Cmd-click resets it; its thumb is accent while
  hovered or dragged. The band frequencies are under the bank on two
  staggered lines (`20`, `25`, `31.5` … `1k`, `1.25k` … `20k`).
- **Multiband.** A band map 120 px tall: the bands as regions of the
  frequency axis, split at the crossovers, the selected one with an accent
  wash. Each region has its name, and its gain change as a warn bar from
  the top with the reading. A crossover is a line with a numbered handle
  that drags across. A click on a region or a tab selects the band; under
  the map, its 220 px transfer graph and its controls, then `All bands`
  (crossovers, knee, output).

While a view shows, it asks the mirror for its meters in each frame
(`Mirror::watch`): the detail meters of its FX, and for the EQ and graphic
EQ views the spectrum; while Listen is on, key listen (`Mirror::listen`).
The session subscribes again when that changes, and
after a frame with no view it subscribes without them. A subscription
replaces the last one, so each one also holds the strips, the cue and
output meters (§5a), telemetry and MIDI. It asks only for what `Capabilities::meters` offers; without it, the
views have no Input, Output, Detector or analyser. A detail value that is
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
and the menu button need its room. The name stays, cut with an ellipsis.

**The menu.** A secondary click or a long press (touch) on a tile, or the
menu button `…` (22 px, at the top right of the selected block), opens the
insert menu. Its entries, in order, each only where it applies:

- Open editor, or Close editor while the window is open: a plug-in that
  runs and is not disabled, while the engine shows editors and the
  plug-in did not say that it has none.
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
  `UpdateFxInScenes`, and the banner says `Updated 2 scenes, 1 locked
  scene skipped.`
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
is a row of cells that wraps to the window width; the screen scrolls when
the show is large, and only the cells in view are drawn. A cell is 48 px
wide: the latch line, a vertical meter 132 px tall (one bar per audio
channel: up to 12 narrow bars with hairline gaps for a surround bus), then the number in mono 10 px and the name, cut to fit.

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

Four columns in a two-axis scroll area. The first: the engine status,
with the engine settings (name, workers, budget, and Apply), DSP time,
the backends and (on a host with one) the Windows VM. The second:
the show, the show library, "Audio and I/O", OSC and Object renderers. The third: the MIDI
map, the new binding, the MIDI inputs and the MIDI outputs. The fourth:
network audio, plug-ins, the preamp drivers and the session.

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

The Show card has the running show's name, Rename, Save, "Save as…" and
"New show…". New show asks for a name and one of the four starters, each
with one line of what it holds, and Create needs a second click: the new
show replaces the running show. The library lists the stored shows; for
the selected one it has Load and Delete (each needs a second click),
Rename, and Refresh.

"Audio and I/O" lists the devices as clock sources, with Tunnel and (where
the engine runs it) AES67; a pick asks before it switches. On a Core Audio
clock, "More devices" follows: a switch for each other Core Audio device
and each stored device that is gone, with its channel counts. A stored
device that is gone says "Not connected" and that its channels are silent.
A device that is turned on goes to the end of the list: its channels come
after the others on the Patch screen. Apply sends the list; it starts a
new session, so it needs a second click. The host's reason why connected
devices are silent shows under the list. Refresh lists
the devices and the MIDI inputs again. Then the show rate ("Use 96 kHz"
needs a second click), the block size, and the channel counts with the
names of the open device. The block size is a control only for a local
device that takes one; for JACK, Tunnel and AES67 it is read-only and says
who sets it.

Under it, Preamps (`screens/setup/preamps.rs`), when the host knows a
preamp target or the show holds a preamp: each target with its inputs
(`In 3`) and `Offline` when its device does not answer; then Owner, a
switch that sends the whole new owner list (`HostChange::PreampOwner`):
only the owner changes a preamp; and "Add to show" (a preamp with the
device's true values, so nothing moves) or "Remove from show". A preamp
of the show that no backend knows reads "Offline: no backend knows its
input", with Remove; a driver preamp reads why instead, in the words of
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
value of each binding (feedback for motor faders and lamps). Network audio has text fields for
Tunnel paths A and B and the AES67 interface (`IPv4[/PREFIX]`, checked
before Apply) and the PTP master switch with priority1. Plug-ins has "Scan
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

Preamp drivers (`screens/setup/drivers.rs`) follow: each installed driver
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
directory>/preamp-drivers/." The session has "Restart the engine". A
change that starts a new session (workers, budget, a new rate, the block
size, the extra devices, a rack time, the plug-in worker cap, a reset of the rack times or an interface of the running clock, a restart) needs a second
click and says that audio stops for a moment; Esc cancels. Under each
group, the host's answer: "Saved.", or "Not saved" with the reason.

On a host with a Windows plug-in VM (`HostReport::vm`), "Windows VM"
follows the engine status: the state (Off, Starting, Ready, Failed), the
live ports (with dead port numbers when any), and a line each for a
needed update and a running installer.
"Restart VM" goes at once; "Reset VM" needs a second click and says that
the plug-ins and licences on C: are deleted. "Show screen" docks the VM
screen full-width above the Setup columns, as the plug-in page docks a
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

Over the input list, "All to A" and "All to B" put every channel on one
source in one request: a virtual soundcheck plays the recording on source
B.

A surround bus in the output list shows its format (`5.1`) and, under its
row, each output it feeds by its channel's name: `Out 1 Main L · Out 2
Main R · Out 3 Main C · Out 4 Main LFE · …`.

In the list, each output that a bus, the cue bus or a direct output feeds
has a small vertical meter after its picker, one bar per channel, of the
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
(Source A or B, chosen over the grid), and output sources (buses, the cue
bus, the direct outputs in use) against backend outputs. The row names and
the column numbers stay in view. A cross point is a 22 px cell: accent when
patched, dim when patched on the side the channel does not play, a dim dot
when the I/O channel feeds or is fed by another row. A stereo row has one
cell per pair. A surround row can start at any output where its channels
fit, so it has one cell per column, its patched range one accent cell
over its columns; a click patches it from that column, or from the last
column where it fits. A click patches or removes; a press and a drag down the grid
patches the rows one to one to the next channels, in one transaction. An
output patch that replaces another source names it and waits for Replace.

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
output and a channel's direct output count as outputs. With no strip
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

Under the grid, Outputs: each bus, the cue bus and each direct output in
use, with its outputs as a chip (`Out 1–2`), or `No output` in warn. It is
read-only; "Change in the Patch matrix" opens the matrix.

## 6b. Scenes

Three columns: the scene list, the selected scene, and the recall scope
editor. Scene recall stays on this screen (decision 7).

The list column starts with Go (`large_button`): a 44 px primary button as
wide as the column that names the next scene, `Go: 12 Interval`. With no
next scene it says `Go`, is off, and its hover says how to choose one.
Under it, Previous and Next move the next scene one scene down or up in
number order, with no recall, and "Undo recall" takes back the last
recall. Undo recall is on only while the engine can undo
(`ScenePointers::undo`), and its hover says that values changed since the
recall go back too. It needs no second click: a recall of the same scene
does the recall again.

The list is in scene number order. At the left of a row, a word beside a
dot names the pointers: `Next` (accent), `Last` (success) or `Last, next`.
A locked scene's row says `Locked` before its ramp time. A click on a row
selects the scene for editing; it does not recall it. Under the list, the
store form.

The selected scene: its number and name (Rename edits both in place),
Recall and "Set as next" (off when it is the next scene), then Update and
Remove, each with a second click. A locked scene has Update and Remove off,
and their hover says why. Then Notes, a text field that commits on Enter or
when it loses focus, the Locked switch, and the ramp times.

The scope editor shows the selected scene's scope or the recall safes.
Its Preamps column (the gain and pad of every preamp) has a mark only in
the "Every strip" row, as Groups. A new show's safes hold Preamps, so the
"Every strip" Preamps mark of the safes is on until the operator turns it
off. For
a locked scene, a line says that the scope is locked, and the grid does not
react and gives the reason on hover.
Under the grid, each FX rule is a row: the FX as `Kick · Insert 2 ·
Compressor` (a plug-in's own name), what it does (`Safe`, `Not safe`,
`Recalled`, `Not recalled`) and "Remove rule". The insert menu adds rules.

## 7. Not done

- The streamed plug-in editor on macOS: a macOS engine shows the window on
  its own screen only. Floating editor windows inside the UI: the editor
  is docked in the plug-in page.
- Export and import of presets. The UI has no file dialogs, as it also
  runs in a browser and on a remote link. The engine's `Get` and `Save`
  are the export and the import for other tools.
- Presets inside the show, and a preset browser screen of its own.
- One shared token crate for Lambda and Superposition. Until then, a change
  to Superposition's tokens is copied here.
- Undo, and Copy and Paste through the system clipboard.
- A momentary talkback soft key (a soft key's toggle can target the
  talkback switch, but it latches), tap tempo soft keys (the feature does
  not exist yet), and soft keys on MIDI controllers (the MIDI map binds the
  same actions).
- A keyboard map of the operator's own.
- Remote preamps: a gain slider (− and + step the device's values), a
  preamp part for each input of a stereo channel, identify, and the two
  values (analogue gain and digital compensation) that gain compensation
  will show (architecture §10).
- Gangs stored in the show (the selection of many is UI state), and
  ganged pan, Pre and inserts. The strip page's output card does not
  gang.
- A drag of an FX between strips on the strip page (the mixer has it), a
  drop that shifts the inserts after it, and the disabled head of the
  plug-in page.
