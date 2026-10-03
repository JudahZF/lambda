#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripMode {
    Mono,
    Stereo,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreampStage {
    pub enabled: bool,
    pub gain_db: f32,
    pub phantom_power: bool,
    pub pad_enabled: bool,
    pub polarity_inverted: bool,
    pub high_pass_enabled: bool,
    pub high_pass_frequency_hz: f32,
}

impl Default for PreampStage {
    fn default() -> Self {
        Self {
            enabled: true,
            gain_db: 0.0,
            phantom_power: false,
            pad_enabled: false,
            polarity_inverted: false,
            high_pass_enabled: false,
            high_pass_frequency_hz: 80.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrimStage {
    pub enabled: bool,
    pub gain_db: f32,
    pub polarity_inverted: bool,
}

impl Default for TrimStage {
    fn default() -> Self {
        Self {
            enabled: true,
            gain_db: 0.0,
            polarity_inverted: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InsertStage {
    pub enabled: bool,
    pub label: String,
    pub mix_percent: f32,
}

impl InsertStage {
    pub fn named(label: impl Into<String>) -> Self {
        Self {
            enabled: false,
            label: label.into(),
            mix_percent: 100.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GateStage {
    pub enabled: bool,
    pub threshold_db: f32,
    pub range_db: f32,
    pub attack_ms: f32,
    pub hold_ms: f32,
    pub release_ms: f32,
}

impl Default for GateStage {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -36.0,
            range_db: 18.0,
            attack_ms: 4.0,
            hold_ms: 60.0,
            release_ms: 120.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeEsserStage {
    pub enabled: bool,
    pub frequency_hz: f32,
    pub threshold_db: f32,
    pub amount_percent: f32,
}

impl Default for DeEsserStage {
    fn default() -> Self {
        Self {
            enabled: false,
            frequency_hz: 6_500.0,
            threshold_db: -22.0,
            amount_percent: 45.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqBand {
    pub enabled: bool,
    pub gain_db: f32,
    pub frequency_hz: f32,
    pub q: f32,
}

impl EqBand {
    pub const fn new(frequency_hz: f32) -> Self {
        Self {
            enabled: true,
            gain_db: 0.0,
            frequency_hz,
            q: 1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EqStage {
    pub enabled: bool,
    pub high_pass_enabled: bool,
    pub high_pass_frequency_hz: f32,
    pub bands: [EqBand; 4],
}

impl Default for EqStage {
    fn default() -> Self {
        Self {
            enabled: false,
            high_pass_enabled: false,
            high_pass_frequency_hz: 70.0,
            bands: [
                EqBand::new(120.0),
                EqBand::new(480.0),
                EqBand::new(2_000.0),
                EqBand::new(8_500.0),
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompressorStage {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub knee_db: f32,
    pub makeup_gain_db: f32,
    pub mix_percent: f32,
}

impl Default for CompressorStage {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 4.0,
            attack_ms: 10.0,
            release_ms: 140.0,
            knee_db: 3.0,
            makeup_gain_db: 0.0,
            mix_percent: 100.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PanStage {
    pub enabled: bool,
    pub position: f32,
}

impl PanStage {
    pub fn control_label(&self, mode: StripMode) -> &'static str {
        match mode {
            StripMode::Mono => "Pan",
            StripMode::Stereo => "Balance",
        }
    }
}

impl Default for PanStage {
    fn default() -> Self {
        Self {
            enabled: true,
            position: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VolumeStage {
    pub enabled: bool,
    pub level_db: f32,
}

impl VolumeStage {
    pub const MIN_DB: f32 = -60.0;
    pub const MAX_DB: f32 = 10.0;
}

impl Default for VolumeStage {
    fn default() -> Self {
        Self {
            enabled: true,
            level_db: 0.0,
        }
    }
}
