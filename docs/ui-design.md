# Lambda UI design

Status: implemented 6 November 2026; mix mode (§4.1), the verbs (§3.1),
names and the layer drag 9 November 2026; Go, Undo recall, scene notes and
the scene lock (§6b) 10 November 2026. It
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
   Bypassed and Not running (faint), Waiting and Connecting (warn),
   Rejected and Missing (fault).
4. The strip names live in the name bar at the bottom of every screen, not
   on the mixer columns.
5. Every strip shows eight insert slots, so the columns have one rhythm. A
   position that the strip does not have is hatched. A channel has four or
   eight positions (`InsertCount`); a bus has four (`BUS_INSERTS`).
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
Go button 44 px, buttons and tabs 26 px, toggles, pickers and rows 22 px,
chips 18 px.

## 3. Frame

Top bar, left to right: `λ Lambda`, the show name with its channel and bus
counts, the screen tabs, the verbs Copy, Paste and Reset with the armed
verb and the clipboard in words (§3.1), and while a mix is active, the mix
state (§4.1).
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

Esc does the first of these that applies: it closes the overlay, cancels a
rename in place, disarms a two-step action, disarms the verb, ends the mix,
or dismisses the notice.

The name bar sits at the bottom of every screen. Each strip has a 112 px
tile in the mixer's layer: the strip colour as a top bar and a faint wash,
the number in mono, the name, the post-fader level, and flags: `M` (warn)
when muted, `PFL` or `AFL` (info) when soloed, a fault dot when a rejection
names it. A tile 96 px wide or more has a `Mix` chip at the right of its
name, which makes the strip the active mix (§4.1). The tiles line up with
the mixer columns; empty columns are dashed. The main section's tiles and
the cue tile stay at the right. A click selects the strip; a double-click
opens it on the strip page.

Under the layer rail, the layer cell shows the shown layer's letter and
steps to the previous (‹) or next (›) layer, so the layer changes from
every screen. In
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
  alignment and pan. Not its name, colour, fader, mute, solo, sends or
  patch.
- A strip's sends: its Mix button (column, tile chip, bus page), for Copy
  and Paste. Every send, with level, pan, tap and on.

The clipboard (`View::clipboard`) holds values, not the source's IDs, so it
works after the source is gone. It lasts for the session.

Each paste is one transaction, plus parameter sets where nothing structural
changes:

- An insert onto a position: an empty position gets a new FX at the
  strip's width; an FX of the same kind takes the values and the bypass
  (sets only); another kind is replaced (remove, then create). A plug-in is
  always replaced, so its state, values and latency reserve come whole.
- A strip onto a strip: position by position as above; a position that the
  copy has empty, or does not have, becomes empty. Then, from a channel to
  a channel, the input values and pan. When the copy fills a position that
  the target lacks (8 against 4), nothing is pasted and the line says why.
- Sends onto a strip: each send that the target lacks is added, and every
  copied send's level, pan, tap and on are set. A send that would make a
  loop (or to the strip itself) is left out, and the line names it. The
  target's other sends stay.

Reset sets an insert to the catalogue defaults of its kind, bypass off (a
plug-in only turns bypass off: its values are not in the catalogue), and a
strip's inserts so, with its input values and pan at the model defaults. It
removes nothing, and it is not on the Mix button.

Each action shows one line as the notice: `Copied EQ 4 from Vox insert 2`,
`Pasted the processing of Vox to Kick`, or why it did not.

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
there.

When the show has no bus, or no bus is patched to an output, a state
line over the strips says so: a warn dot and `No main bus` or `No output`,
one sentence, and the one action that fixes it ("Add main bus…" opens the
add-bus form on Main; "Open Patch" opens the Patch screen).

The add-channels form selects the template named Standard when the show
has one ("None" stays a choice). Each template row has Remove, then
Confirm, which removes the template and leaves the form open. "Patch inputs" (on) patches source A of
each new channel to the next input that no channel uses, in order; a
stereo channel takes the next free pair. Channels past the last free input
stay unpatched. The add-bus form starts on Main when the show has no main
bus, else on Aux. For a main bus, "Send strips to it" adds a post-fader
send from every channel, group and FX return that sends to no main bus,
and "Patch outputs" patches it to the first free outputs. Both are on, and
everything goes in one transaction. For an FX return, "Effect" offers None
or each FX kind that the engine runs and that has a mix parameter
(`mix_percent` in the catalogue). With an effect, the one transaction adds
the bus, named after the effect (`Reverb`, then `Reverb 2`), the effect in
its first insert at 100 % mix, and the send to each main bus. Then the new
bus is the active mix, so the next move raises a send to it.

A column is a card, 112 px in the main section. Top to bottom: the colour
rail; the input chip (`In 3`, or `No input` in warn; a click opens the
input picker) and the source side; the input meter; eight insert slots;
Mute; PFL and AFL; Mix; pan; the fader with its post-fader meter and
scales; `fader` and the level, or `Rejected`. The selected strip has the
accent ring. A click on the card's free space selects it; a double-click
opens it. A column narrower than 96 px (16 columns on a laptop) puts PFL
and AFL on a row each, leaves out the fader and meter scales and the pan
reading, and shortens "No input" to "None" and "+ Add FX" to "+ FX".

An insert slot shows its number, the FX name, and at the right the gain
reduction or a state dot. The first empty slot says "+ Add FX". A click on
a filled slot opens it on the strip page; a click on an empty one opens the
FX picker. A placeholder's name is faint and its words show on hover.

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
  send pan when B is stereo, and the send level on the fader, with its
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

## 5. Strip page

The header: the colour, the number, the name, chips for width, input and
insert count (and `Rejected`), then at the right previous, next and
"Strip settings…". A click on the name edits it in place: Enter renames
the strip, Esc or a click elsewhere cancels. The settings popover holds the
name, the colour, Move left and right, Width, "Save inserts as template…"
(a channel), "Name strips…" and Remove.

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

The block row follows the signal: the input block (trim, polarity and
alignment of a channel; preset, inputs and the count of sources of a bus),
then the
eight insert blocks. An insert block shows the FX name and its gain
reduction or state. Empty positions are dashed; missing ones are hatched.
An insert block with an FX drags onto an empty position of the same strip
(`MoveFx`); the position under the pointer says "Move here". A filled
position is not a target: `MoveFx` needs an empty one, so two moves in one
transaction cannot swap two FX.

The selected block opens in a popout under the row, with a caret that
points at it. `View::insert` selects the block: `None` is the input. The
input popout of a channel has the source, trim, polarity and alignment. The
input popout of a bus has its input connections (32, 64, 128 or 256, as
the engine offers; a pick sends `SetBusProfile`, and a refusal shows as
usual), Mix (the bus becomes the active mix and the
mixer shows), "+ Add source" (a picker of the strips that can send to the
bus and do not; a click adds the send at the bus's preset tap), and its
sources: each strip that sends to it, with On, Pre fader, Remove (two
steps), the level, and the pan when the bus is stereo. A click on a
source's name selects that strip. An insert
popout has the FX state, Bypass and Remove, and the FX parameters. An
empty insert's popout offers Add FX. A plug-in's page has its latency
reserve as a number field with Apply, then "Confirm: recompiles" (a new
reserve recompiles the show), and "Store state in show": the engine keeps a
plug-in's state in the show only when a client asks
(`PluginRequest::State`; it commits `SetPluginState` when the state
changed).

At the right: the sends card (on, pre fader, remove, level and pan of each
send, and Add send) and the output card (pan, fader and meter, Mute, PFL,
AFL).

## 6. Setup

Four columns. The first: the engine status, with the engine settings
(name, workers, budget, and Apply), DSP time and the backends. The second:
the show, the show library, "Audio and I/O" and OSC. The third: the MIDI
map, the new binding and the MIDI inputs. The fourth: network audio,
plug-ins and the session.

The Show card has the running show's name, Rename, Save, "Save as…" and
"New show…". New show asks for a name and one of the four starters, each
with one line of what it holds, and Create needs a second click: the new
show replaces the running show. The library lists the stored shows; for
the selected one it has Load and Delete (each needs a second click),
Rename, and Refresh.

"Audio and I/O" lists the devices as clock sources, with Tunnel and (where
the engine runs it) AES67; a pick asks before it switches. Refresh lists
the devices and the MIDI inputs again. Then the show rate ("Use 96 kHz"
needs a second click), the block size, and the channel counts with the
names of the open device. The block size is a control only for a local
device that takes one; for JACK, Tunnel and AES67 it is read-only and says
who sets it.

The host settings are host requests, the same on the in-process and a
remote link. MIDI inputs are switches, one per input that the host lists;
a set input that is missing says so. Network audio has text fields for
Tunnel paths A and B and the AES67 interface (`IPv4[/PREFIX]`, checked
before Apply) and the PTP master switch with priority1. Plug-ins has "Scan
again" and a Scanning state. The session has "Restart the engine". A
change that starts a new session (workers, budget, a new rate, the block
size or an interface of the running clock, a restart) needs a second
click and says that audio stops for a moment; Esc cancels. Under each
group, the host's answer: "Saved.", or "Not saved" with the reason.

## 6a. Patch

A switch at the top shows the patch as a list or a matrix. Where the
backend names its channels, every label of an I/O channel has the name
after the number, `In 3 · capture_3`, cut at its start when long.

Over the input list, "All to A" and "All to B" put every channel on one
source in one request: a virtual soundcheck plays the recording on source
B.

The matrix has two grids in scroll areas: channels against backend inputs
(Source A or B, chosen over the grid), and output sources (buses, the cue
bus, the direct outputs in use) against backend outputs. The row names and
the column numbers stay in view. A cross point is a 22 px cell: accent when
patched, dim when patched on the side the channel does not play, a dim dot
when the I/O channel feeds or is fed by another row. A stereo row has one
cell per pair. A click patches or removes; a press and a drag down the grid
patches the rows one to one to the next channels, in one transaction. An
output patch that replaces another source names it and waits for Replace.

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

The scope editor shows the selected scene's scope or the recall safes. For
a locked scene, a line says that the scope is locked, and the grid does not
react and gives the reason on hover.

## 7. Not done

- Response curves for EQ and dynamics in the blocks and the popout.
- One shared token crate for Lambda and Superposition. Until then, a change
  to Superposition's tokens is copied here.
- Undo, and Copy and Paste through the system clipboard.
