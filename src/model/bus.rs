use super::color::StripColor;
use super::console::BusId;
use super::stages::{
    CompressorStage, DeEsserStage, EqStage, GateStage, InsertStage, PanStage, StripMode, TrimStage,
    VolumeStage,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusType {
    Generic,
    Main,
    Fx,
    Aux,
    Matrix,
    Group,
    Etc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusStageSlot {
    Trim,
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

pub const BUS_STAGE_CHAIN: [BusStageSlot; 10] = [
    BusStageSlot::Trim,
    BusStageSlot::Insert1,
    BusStageSlot::Gate,
    BusStageSlot::DeEsser,
    BusStageSlot::Insert2,
    BusStageSlot::Eq,
    BusStageSlot::Compressor,
    BusStageSlot::Insert3,
    BusStageSlot::Pan,
    BusStageSlot::Volume,
];

#[derive(Clone, Debug, PartialEq)]
pub struct BusStripState {
    pub id: BusId,
    pub name: String,
    pub color: StripColor,
    pub bus_type: BusType,
    pub mode: StripMode,
    pub muted: bool,
    pub soloed: bool,
    pub trim: TrimStage,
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

impl BusStripState {
    pub fn default_for(id: BusId) -> Self {
        Self {
            id,
            name: format!("Bus {:02}", id.0),
            color: StripColor::default(),
            bus_type: BusType::Generic,
            mode: StripMode::Stereo,
            muted: false,
            soloed: false,
            trim: TrimStage::default(),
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

    pub fn chain_slots() -> &'static [BusStageSlot] {
        &BUS_STAGE_CHAIN
    }
}
