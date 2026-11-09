# Lambda UI design

Status: implemented 6 November 2026. It replaces the Quanta Bench style
(one monospace face, hairline columns, inverted selection). The style is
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

Heights: top bar 52 px, banner 42 px (a 36 px card), name bar 64 px,
buttons and tabs 26 px, toggles, pickers and rows 22 px, chips 18 px.

## 3. Frame

Top bar, left to right: `λ Lambda`, the show name with its channel and bus
counts, and the screen tabs. At the right: the engine readouts in mono (DSP,
misses, underruns, a waiting transaction, rate, block, latency, workers),
then the engine pill (`PC · Online`, `Connecting`, `Offline`). Readouts
that do not fit are left out whole, from the end.

Banners sit under the top bar, one per notice: a rounded card in the tint
of its level, the title in the level colour, the message, and its actions
at the right.

The name bar sits at the bottom of every screen. Each strip has a 112 px
tile in the mixer's layer: the strip colour as a top bar and a faint wash,
the number in mono, the name, the post-fader level, and flags: `M` (warn)
when muted, `PFL` or `AFL` (info) when soloed, a fault dot when a rejection
names it. The tiles line up with the mixer columns; empty columns are
dashed. The main section's tiles and the cue tile stay at the right. A
click selects the strip; a double-click opens it on the strip page.

Under the layer rail, the layer cell shows the shown layer's letter and
steps to the previous (‹) or next (›) layer, so the layer changes from
every screen. In
edit mode the tiles and empty columns have a dashed accent outline, and a
click on one opens the strip picker for its column.

## 4. Mixer

The layer rail at the left (72 px) has a button per layer, by letter; the
shown layer is accent. At its foot: Edit, which turns on edit mode, and
Size, which picks 8, 12 or 16 columns. In edit mode the rail adds "+ New"
under the layers and "Layer…" over Edit.

- The strip picker (a click on an empty column, or in edit mode on any
  name tile) lists every channel and bus with its number, marks the current
  one, and has Clear column, Add channels… and Add bus….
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
has one ("None" stays a choice). "Patch inputs" (on) patches source A of
each new channel to the next input that no channel uses, in order; a
stereo channel takes the next free pair. Channels past the last free input
stay unpatched. The add-bus form starts on Main when the show has no main
bus, else on Aux. For a main bus, "Send strips to it" adds a post-fader
send from every channel, group and FX return that sends to no main bus,
and "Patch outputs" patches it to the first free outputs. Both are on, and
everything goes in one transaction.

A column is a card, 112 px in the main section. Top to bottom: the colour rail; the input chip
(`In 3`, or `No input` in warn; a click opens the input picker) and the
source side; the input meter; eight insert slots; Mute; PFL and AFL; pan;
the fader with its post-fader meter and scales; `fader` and the level, or
`Rejected`. The selected strip has the accent ring. A click on the card's
free space selects it; a double-click opens it. A column narrower than
96 px (16 columns on a laptop) puts PFL and AFL on a row each, leaves out
the fader and meter scales and the pan reading, and shortens "No input" to
"None" and "+ Add FX" to "+ FX".

An insert slot shows its number, the FX name, and at the right the gain
reduction or a state dot. The first empty slot says "+ Add FX". A click on
a filled slot opens it on the strip page; a click on an empty one opens the
FX picker. A placeholder's name is faint and its words show on hover.

## 5. Strip page

The header: the colour, the number, the name, chips for width, input and
insert count (and `Rejected`), then at the right previous, next and
"Strip settings…". The settings popover holds the name, the colour, Move
left and right, and Remove.

Under the header, the reasons of a rejection that names the strip.

The block row follows the signal: the input block (trim, polarity and
alignment of a channel; preset, inputs and senders of a bus), then the
eight insert blocks. An insert block shows the FX name and its gain
reduction or state. Empty positions are dashed; missing ones are hatched.

The selected block opens in a popout under the row, with a caret that
points at it. `View::insert` selects the block: `None` is the input. The
input popout has the source, trim, polarity and alignment. An insert
popout has the FX state, Bypass and Remove, and the FX parameters. An
empty insert's popout offers Add FX.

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

The matrix has two grids in scroll areas: channels against backend inputs
(Source A or B, chosen over the grid), and output sources (buses, the cue
bus, the direct outputs in use) against backend outputs. The row names and
the column numbers stay in view. A cross point is a 22 px cell: accent when
patched, dim when patched on the side the channel does not play, a dim dot
when the I/O channel feeds or is fed by another row. A stereo row has one
cell per pair. A click patches or removes; a press and a drag down the grid
patches the rows one to one to the next channels, in one transaction. An
output patch that replaces another source names it and waits for Replace.

## 7. Not done

- Response curves for EQ and dynamics in the blocks and the popout.
- One shared token crate for Lambda and Superposition. Until then, a change
  to Superposition's tokens is copied here.
