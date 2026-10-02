use eframe::egui::Color32;

/// A small, curated palette of strip tints. Kept restrained on purpose —
/// the idea is to group instruments visually, not to redecorate the console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripColor {
    Slate,
    Teal,
    Cyan,
    Cobalt,
    Violet,
    Magenta,
    Coral,
    Amber,
    Ochre,
    Lime,
    Moss,
    Rose,
}

impl StripColor {
    pub const ALL: [StripColor; 12] = [
        StripColor::Slate,
        StripColor::Teal,
        StripColor::Cyan,
        StripColor::Cobalt,
        StripColor::Violet,
        StripColor::Magenta,
        StripColor::Rose,
        StripColor::Coral,
        StripColor::Amber,
        StripColor::Ochre,
        StripColor::Lime,
        StripColor::Moss,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StripColor::Slate => "Slate",
            StripColor::Teal => "Teal",
            StripColor::Cyan => "Cyan",
            StripColor::Cobalt => "Cobalt",
            StripColor::Violet => "Violet",
            StripColor::Magenta => "Magenta",
            StripColor::Coral => "Coral",
            StripColor::Amber => "Amber",
            StripColor::Ochre => "Ochre",
            StripColor::Lime => "Lime",
            StripColor::Moss => "Moss",
            StripColor::Rose => "Rose",
        }
    }

    /// Primary rail / accent color — saturated but not fluorescent.
    pub fn rail(self) -> Color32 {
        match self {
            StripColor::Slate => Color32::from_rgb(122, 138, 160),
            StripColor::Teal => Color32::from_rgb(112, 204, 188),
            StripColor::Cyan => Color32::from_rgb(108, 186, 214),
            StripColor::Cobalt => Color32::from_rgb(120, 148, 220),
            StripColor::Violet => Color32::from_rgb(160, 140, 220),
            StripColor::Magenta => Color32::from_rgb(200, 122, 180),
            StripColor::Coral => Color32::from_rgb(224, 138, 122),
            StripColor::Amber => Color32::from_rgb(224, 172, 102),
            StripColor::Ochre => Color32::from_rgb(196, 168, 108),
            StripColor::Lime => Color32::from_rgb(184, 204, 120),
            StripColor::Moss => Color32::from_rgb(134, 176, 128),
            StripColor::Rose => Color32::from_rgb(220, 140, 156),
        }
    }

    /// Dim wash used for selected-row backgrounds. Very low saturation.
    pub fn wash(self) -> Color32 {
        let rail = self.rail();
        Color32::from_rgba_unmultiplied(rail.r(), rail.g(), rail.b(), 30)
    }
}

impl Default for StripColor {
    fn default() -> Self {
        StripColor::Slate
    }
}
