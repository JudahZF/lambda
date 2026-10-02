use super::color::StripColor;
use super::console::{BusId, ChannelId};
use super::stages::{
    CompressorStage, DeEsserStage, EqStage, GateStage, InsertStage, PanStage, PreampStage,
    StripMode, VolumeStage,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSlot {
    A,
    B,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelInputState {
    pub active_slot: InputSlot,
    pub label_a: String,
    pub label_b: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelStageSlot {
    Preamp,
    Insert1,
    Gate,
    DeEsser,
    Insert2,
    Eq,
    Compressor,
    Insert3,
    Pan,
    Volume,
}

pub const CHANNEL_STAGE_CHAIN: [ChannelStageSlot; 10] = [
    ChannelStageSlot::Preamp,
    ChannelStageSlot::Insert1,
    ChannelStageSlot::Gate,
    ChannelStageSlot::DeEsser,
    ChannelStageSlot::Insert2,
    ChannelStageSlot::Eq,
    ChannelStageSlot::Compressor,
    ChannelStageSlot::Insert3,
    ChannelStageSlot::Pan,
    ChannelStageSlot::Volume,
];

#[derive(Clone, Debug, PartialEq)]
pub struct ChannelStripState {
    pub id: ChannelId,
    pub name: String,
    pub color: StripColor,
    pub mode: StripMode,
    pub active_input: InputSlot,
    pub input_label_a: String,
    pub input_label_b: String,
    pub assigned_bus_ids: Vec<BusId>,
    pub muted: bool,
    pub soloed: bool,
    pub preamp: PreampStage,
    pub insert1: InsertStage,
    pub gate: GateStage,
    pub de_esser: DeEsserStage,
    pub insert2: InsertStage,
    pub eq: EqStage,
    pub compressor: CompressorStage,
    pub insert3: InsertStage,
    pub pan: PanStage,
    pub volume: VolumeStage,
}

impl ChannelStripState {
    pub fn default_for(id: ChannelId) -> Self {
        Self {
            id,
            name: format!("CH {:03}", id.0),
            color: StripColor::default(),
            mode: StripMode::Mono,
            active_input: InputSlot::A,
            input_label_a: "Input A".to_owned(),
            input_label_b: "Input B".to_owned(),
            assigned_bus_ids: Vec::new(),
            muted: false,
            soloed: false,
            preamp: PreampStage::default(),
            insert1: InsertStage::named("Insert 1"),
            gate: GateStage::default(),
            de_esser: DeEsserStage::default(),
            insert2: InsertStage::named("Insert 2"),
            eq: EqStage::default(),
            compressor: CompressorStage::default(),
            insert3: InsertStage::named("Insert 3"),
            pan: PanStage::default(),
            volume: VolumeStage::default(),
        }
    }

    pub fn input_state(&self) -> ChannelInputState {
        ChannelInputState {
            active_slot: self.active_input,
            label_a: self.input_label_a.clone(),
            label_b: self.input_label_b.clone(),
        }
    }

    pub fn input_label(&self, slot: InputSlot) -> &str {
        match slot {
            InputSlot::A => &self.input_label_a,
            InputSlot::B => &self.input_label_b,
        }
    }

    pub fn chain_slots() -> &'static [ChannelStageSlot] {
        &CHANNEL_STAGE_CHAIN
    }
}
