use std::fmt;

use super::bus::BusStripState;
use super::channel::{ChannelInputState, ChannelStripState};
use super::color::StripColor;

pub const CHANNEL_COUNT: usize = 128;
pub const BUS_COUNT: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChannelId(pub u16);

impl ChannelId {
    pub fn as_index(self) -> usize {
        usize::from(self.0.saturating_sub(1))
    }
}

impl fmt::Display for ChannelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CH {:03}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BusId(pub u8);

impl BusId {
    pub fn as_index(self) -> usize {
        usize::from(self.0.saturating_sub(1))
    }
}

impl fmt::Display for BusId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bus {:02}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Channels,
    Busses,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Channel(ChannelId),
    Bus(BusId),
}

/// Which processing stage is shown in the central editor for the selected
/// strip. The same set of tabs applies to channels and busses — only the
/// first tab differs (Preamp for channels, Trim for busses), and "Input"
/// is hidden when a bus is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageTab {
    Setup,
    Input,
    Head,
    Insert1,
    Gate,
    DeEsser,
    Insert2,
    Eq,
    Compressor,
    Insert3,
    Pan,
    Volume,
    Routing,
}

impl StageTab {
    pub const CHANNEL_ORDER: [StageTab; 13] = [
        StageTab::Setup,
        StageTab::Input,
        StageTab::Head,
        StageTab::Insert1,
        StageTab::Gate,
        StageTab::DeEsser,
        StageTab::Insert2,
        StageTab::Eq,
        StageTab::Compressor,
        StageTab::Insert3,
        StageTab::Pan,
        StageTab::Volume,
        StageTab::Routing,
    ];

    pub const BUS_ORDER: [StageTab; 11] = [
        StageTab::Setup,
        StageTab::Head,
        StageTab::Insert1,
        StageTab::Gate,
        StageTab::DeEsser,
        StageTab::Insert2,
        StageTab::Eq,
        StageTab::Compressor,
        StageTab::Insert3,
        StageTab::Pan,
        StageTab::Volume,
    ];

    /// Short label shown in the tab bar.
    pub fn short_label(self, is_bus: bool) -> &'static str {
        match self {
            StageTab::Setup => "Setup",
            StageTab::Input => "Input",
            StageTab::Head => {
                if is_bus {
                    "Trim"
                } else {
                    "Preamp"
                }
            }
            StageTab::Insert1 => "Ins 1",
            StageTab::Gate => "Gate",
            StageTab::DeEsser => "De-Ess",
            StageTab::Insert2 => "Ins 2",
            StageTab::Eq => "EQ",
            StageTab::Compressor => "Comp",
            StageTab::Insert3 => "Ins 3",
            StageTab::Pan => "Pan",
            StageTab::Volume => "Volume",
            StageTab::Routing => "Routing",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ConsoleState {
    pub channels: Vec<ChannelStripState>,
    pub busses: Vec<BusStripState>,
    pub view_mode: ViewMode,
    pub selection: Selection,
    pub stage_tab: StageTab,
    last_channel_selection: ChannelId,
    last_bus_selection: BusId,
}

impl ConsoleState {
    pub fn new(channels: Vec<ChannelStripState>, busses: Vec<BusStripState>) -> Self {
        let first_channel = channels
            .first()
            .map(|strip| strip.id)
            .unwrap_or(ChannelId(1));
        let first_bus = busses.first().map(|strip| strip.id).unwrap_or(BusId(1));

        Self {
            channels,
            busses,
            view_mode: ViewMode::Channels,
            selection: Selection::Channel(first_channel),
            stage_tab: StageTab::Head,
            last_channel_selection: first_channel,
            last_bus_selection: first_bus,
        }
    }

    pub fn default_channels() -> Vec<ChannelStripState> {
        (1..=CHANNEL_COUNT)
            .map(|index| {
                let mut strip = ChannelStripState::default_for(ChannelId(index as u16));
                // Seed a bit of visual variety so the empty default state
                // shows what the color coding is for, without committing
                // to specific instrument groupings.
                strip.color = seeded_strip_color(index);
                strip
            })
            .collect()
    }

    pub fn default_busses() -> Vec<BusStripState> {
        (1..=BUS_COUNT)
            .map(|index| {
                let mut strip = BusStripState::default_for(BusId(index as u8));
                strip.color = seeded_strip_color(index + 5);
                strip
            })
            .collect()
    }

    /// Tabs to show for the current selection.
    pub fn stage_tabs(&self) -> &'static [StageTab] {
        match self.selection {
            Selection::Channel(_) => &StageTab::CHANNEL_ORDER,
            Selection::Bus(_) => &StageTab::BUS_ORDER,
        }
    }

    pub fn is_bus_selected(&self) -> bool {
        matches!(self.selection, Selection::Bus(_))
    }

    pub fn set_stage_tab(&mut self, tab: StageTab) {
        let allowed = self.stage_tabs();
        if allowed.contains(&tab) {
            self.stage_tab = tab;
        } else if let Some(first) = allowed.first() {
            self.stage_tab = *first;
        }
    }

    /// Clamp stage tab if the current selection no longer allows it.
    fn ensure_stage_tab_valid(&mut self) {
        let allowed = self.stage_tabs();
        if !allowed.contains(&self.stage_tab) {
            if let Some(first) = allowed.iter().find(|t| **t == StageTab::Head) {
                self.stage_tab = *first;
            } else if let Some(first) = allowed.first() {
                self.stage_tab = *first;
            }
        }
    }

    pub fn set_view_mode(&mut self, mode: ViewMode) {
        self.view_mode = mode;
        self.selection = match mode {
            ViewMode::Channels => Selection::Channel(self.last_channel_selection),
            ViewMode::Busses => Selection::Bus(self.last_bus_selection),
        };
        self.ensure_stage_tab_valid();
    }

    pub fn select_channel(&mut self, id: ChannelId) {
        self.view_mode = ViewMode::Channels;
        self.selection = Selection::Channel(id);
        self.last_channel_selection = id;
        self.ensure_stage_tab_valid();
    }

    pub fn select_bus(&mut self, id: BusId) {
        self.view_mode = ViewMode::Busses;
        self.selection = Selection::Bus(id);
        self.last_bus_selection = id;
        self.ensure_stage_tab_valid();
    }

    pub fn selected_color(&self) -> StripColor {
        match self.selection {
            Selection::Channel(id) => self
                .channels
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.color)
                .unwrap_or_default(),
            Selection::Bus(id) => self
                .busses
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.color)
                .unwrap_or_default(),
        }
    }

    pub fn selected_channel(&self) -> Option<&ChannelStripState> {
        match self.selection {
            Selection::Channel(id) => self.channels.iter().find(|strip| strip.id == id),
            Selection::Bus(_) => None,
        }
    }

    pub fn selected_channel_mut(&mut self) -> Option<&mut ChannelStripState> {
        match self.selection {
            Selection::Channel(id) => self.channels.iter_mut().find(|strip| strip.id == id),
            Selection::Bus(_) => None,
        }
    }

    pub fn selected_bus(&self) -> Option<&BusStripState> {
        match self.selection {
            Selection::Bus(id) => self.busses.iter().find(|strip| strip.id == id),
            Selection::Channel(_) => None,
        }
    }

    pub fn selected_bus_mut(&mut self) -> Option<&mut BusStripState> {
        match self.selection {
            Selection::Bus(id) => self.busses.iter_mut().find(|strip| strip.id == id),
            Selection::Channel(_) => None,
        }
    }

    pub fn selected_name(&self) -> String {
        match self.selection {
            Selection::Channel(id) => self
                .channels
                .iter()
                .find(|strip| strip.id == id)
                .map(|strip| {
                    if strip.name == id.to_string() {
                        id.to_string()
                    } else {
                        format!("{id} · {}", strip.name)
                    }
                })
                .unwrap_or_else(|| id.to_string()),
            Selection::Bus(id) => self
                .busses
                .iter()
                .find(|strip| strip.id == id)
                .map(|strip| {
                    if strip.name == id.to_string() {
                        id.to_string()
                    } else {
                        format!("{id} · {}", strip.name)
                    }
                })
                .unwrap_or_else(|| id.to_string()),
        }
    }

    pub fn selected_bus_summaries(&self) -> Vec<(BusId, String)> {
        self.busses
            .iter()
            .map(|bus| {
                let label = if bus.name == bus.id.to_string() {
                    bus.id.to_string()
                } else {
                    format!("{} · {}", bus.id, bus.name)
                };
                (bus.id, label)
            })
            .collect()
    }
}

impl Default for ConsoleState {
    fn default() -> Self {
        Self::new(Self::default_channels(), Self::default_busses())
    }
}

/// Deterministic, repeatable mapping from an index into the curated strip
/// color palette. We only vary 1 out of every 4 strips so that the default
/// state stays predominantly slate — colors read as intentional grouping
/// rather than visual noise.
fn seeded_strip_color(index: usize) -> StripColor {
    if index % 4 != 0 {
        return StripColor::Slate;
    }
    let palette = [
        StripColor::Teal,
        StripColor::Cyan,
        StripColor::Amber,
        StripColor::Coral,
        StripColor::Violet,
        StripColor::Lime,
        StripColor::Rose,
        StripColor::Cobalt,
        StripColor::Ochre,
        StripColor::Moss,
        StripColor::Magenta,
    ];
    palette[(index / 4) % palette.len()]
}

pub trait StripInputExposure {
    fn channel_input_state(&self) -> Option<ChannelInputState>;
}

impl StripInputExposure for ChannelStripState {
    fn channel_input_state(&self) -> Option<ChannelInputState> {
        Some(self.input_state())
    }
}

impl StripInputExposure for BusStripState {
    fn channel_input_state(&self) -> Option<ChannelInputState> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BusStageSlot, BusType, ChannelStageSlot, ChannelStripState, StripMode};

    #[test]
    fn default_factory_builds_expected_channel_and_bus_counts() {
        let console = ConsoleState::default();
        assert_eq!(console.channels.len(), CHANNEL_COUNT);
        assert_eq!(console.busses.len(), BUS_COUNT);
    }

    #[test]
    fn channels_expose_input_state_and_busses_do_not() {
        let console = ConsoleState::default();
        let channel = &console.channels[0];
        let bus = &console.busses[0];

        let input_state = channel.channel_input_state().expect("channel input state");
        assert_eq!(input_state.active_slot, crate::model::InputSlot::A);
        assert_eq!(input_state.label_a, "Input A");
        assert_eq!(input_state.label_b, "Input B");
        assert_eq!(bus.channel_input_state(), None);
    }

    #[test]
    fn channel_chain_has_three_insert_slots_in_fixed_positions() {
        let chain = ChannelStripState::chain_slots();
        assert_eq!(chain.len(), 10);
        assert_eq!(chain[1], ChannelStageSlot::Insert1);
        assert_eq!(chain[4], ChannelStageSlot::Insert2);
        assert_eq!(chain[7], ChannelStageSlot::Insert3);
        assert_ne!(chain[1], chain[4]);
        assert_ne!(chain[4], chain[7]);
        assert_ne!(chain[1], chain[7]);
    }

    #[test]
    fn bus_defaults_are_generic_and_stereo() {
        let console = ConsoleState::default();
        let bus = &console.busses[0];
        assert_eq!(bus.bus_type, BusType::Generic);
        assert_eq!(bus.mode, StripMode::Stereo);
        assert_eq!(BusStripState::chain_slots()[0], BusStageSlot::Trim);
    }

    #[test]
    fn selection_tracks_last_selection_for_each_view() {
        let mut console = ConsoleState::default();

        assert_eq!(console.view_mode, ViewMode::Channels);
        assert_eq!(console.selection, Selection::Channel(ChannelId(1)));

        console.select_channel(ChannelId(17));
        console.set_view_mode(ViewMode::Busses);
        assert_eq!(console.selection, Selection::Bus(BusId(1)));

        console.select_bus(BusId(9));
        console.set_view_mode(ViewMode::Channels);
        assert_eq!(console.selection, Selection::Channel(ChannelId(17)));

        console.set_view_mode(ViewMode::Busses);
        assert_eq!(console.selection, Selection::Bus(BusId(9)));
    }
}
