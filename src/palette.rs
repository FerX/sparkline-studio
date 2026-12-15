//! Canonical processing identities; RGB is presentation, never identity.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum PaletteKey {
    #[serde(rename = "Gray")]
    Gray,
    #[serde(rename = "Blue")]
    Blue,
    #[serde(rename = "Red")]
    Red,
    #[serde(rename = "Green")]
    Green,
    #[serde(rename = "Yellow")]
    Yellow,
    #[serde(rename = "Orange")]
    Orange,
    #[serde(rename = "Cyan")]
    Cyan,
    #[serde(rename = "Magenta")]
    Magenta,
    #[serde(rename = "Silver")]
    Silver,
    #[serde(rename = "Indigo")]
    Indigo,
    #[serde(rename = "Dark red")]
    DarkRed,
    #[serde(rename = "Dark green")]
    DarkGreen,
    #[serde(rename = "Olive")]
    Olive,
    #[serde(rename = "Brown")]
    Brown,
    #[serde(rename = "Sky")]
    Sky,
    #[serde(rename = "Purple")]
    Purple,
    #[serde(rename = "Light gray")]
    LightGray,
    #[serde(rename = "Slate")]
    Slate,
    #[serde(rename = "Rose")]
    Rose,
    #[serde(rename = "Royal")]
    Royal,
    #[serde(rename = "Mint")]
    Mint,
    #[serde(rename = "Sand")]
    Sand,
    #[serde(rename = "Coral")]
    Coral,
    #[serde(rename = "Pink")]
    Pink,
    #[serde(rename = "Lilac")]
    Lilac,
    #[serde(rename = "Gold")]
    Gold,
    #[serde(rename = "Teal")]
    Teal,
    #[serde(rename = "Deep teal")]
    DeepTeal,
    #[serde(rename = "Pale green")]
    PaleGreen,
    #[serde(rename = "Pale yellow")]
    PaleYellow,
    #[serde(rename = "T1")]
    Tool1,
    #[serde(rename = "T2")]
    Tool2,
}
/// Only palette keys are portable. Custom IDs are local to the originating project and Job.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateLayer {
    Palette(PaletteKey),
    Custom {
        id: crate::document::LayerId,
        scope: [u8; 32],
    },
}

impl PaletteKey {
    pub const ALL: [Self; 32] = [
        Self::Gray,
        Self::Blue,
        Self::Red,
        Self::Green,
        Self::Yellow,
        Self::Orange,
        Self::Cyan,
        Self::Magenta,
        Self::Silver,
        Self::Indigo,
        Self::DarkRed,
        Self::DarkGreen,
        Self::Olive,
        Self::Brown,
        Self::Sky,
        Self::Purple,
        Self::LightGray,
        Self::Slate,
        Self::Rose,
        Self::Royal,
        Self::Mint,
        Self::Sand,
        Self::Coral,
        Self::Pink,
        Self::Lilac,
        Self::Gold,
        Self::Teal,
        Self::DeepTeal,
        Self::PaleGreen,
        Self::PaleYellow,
        Self::Tool1,
        Self::Tool2,
    ];
    pub const PROCESSING: [Self; 30] = [
        Self::Gray,
        Self::Blue,
        Self::Red,
        Self::Green,
        Self::Yellow,
        Self::Orange,
        Self::Cyan,
        Self::Magenta,
        Self::Silver,
        Self::Indigo,
        Self::DarkRed,
        Self::DarkGreen,
        Self::Olive,
        Self::Brown,
        Self::Sky,
        Self::Purple,
        Self::LightGray,
        Self::Slate,
        Self::Rose,
        Self::Royal,
        Self::Mint,
        Self::Sand,
        Self::Coral,
        Self::Pink,
        Self::Lilac,
        Self::Gold,
        Self::Teal,
        Self::DeepTeal,
        Self::PaleGreen,
        Self::PaleYellow,
    ];
    pub const fn stable_name(self) -> &'static str {
        match self {
            Self::Gray => "Gray",
            Self::Blue => "Blue",
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Yellow => "Yellow",
            Self::Orange => "Orange",
            Self::Cyan => "Cyan",
            Self::Magenta => "Magenta",
            Self::Silver => "Silver",
            Self::Indigo => "Indigo",
            Self::DarkRed => "Dark red",
            Self::DarkGreen => "Dark green",
            Self::Olive => "Olive",
            Self::Brown => "Brown",
            Self::Sky => "Sky",
            Self::Purple => "Purple",
            Self::LightGray => "Light gray",
            Self::Slate => "Slate",
            Self::Rose => "Rose",
            Self::Royal => "Royal",
            Self::Mint => "Mint",
            Self::Sand => "Sand",
            Self::Coral => "Coral",
            Self::Pink => "Pink",
            Self::Lilac => "Lilac",
            Self::Gold => "Gold",
            Self::Teal => "Teal",
            Self::DeepTeal => "Deep teal",
            Self::PaleGreen => "Pale green",
            Self::PaleYellow => "Pale yellow",
            Self::Tool1 => "T1",
            Self::Tool2 => "T2",
        }
    }
    pub const fn swatch_rgb(self) -> [u8; 3] {
        match self {
            Self::Gray => [0, 0, 0],
            Self::Blue => [23, 108, 255],
            Self::Red => [255, 32, 32],
            Self::Green => [0, 213, 26],
            Self::Yellow => [238, 238, 0],
            Self::Orange => [255, 138, 0],
            Self::Cyan => [0, 214, 224],
            Self::Magenta => [232, 0, 237],
            Self::Silver => [170, 170, 170],
            Self::Indigo => [34, 34, 203],
            Self::DarkRed => [174, 21, 21],
            Self::DarkGreen => [21, 128, 0],
            Self::Olive => [163, 170, 0],
            Self::Brown => [171, 96, 0],
            Self::Sky => [24, 181, 223],
            Self::Purple => [149, 0, 156],
            Self::LightGray => [187, 187, 187],
            Self::Slate => [104, 109, 136],
            Self::Rose => [170, 107, 121],
            Self::Royal => [63, 109, 218],
            Self::Mint => [64, 207, 135],
            Self::Sand => [219, 200, 174],
            Self::Coral => [248, 121, 74],
            Self::Pink => [243, 134, 184],
            Self::Lilac => [197, 140, 236],
            Self::Gold => [233, 182, 34],
            Self::Teal => [35, 150, 155],
            Self::DeepTeal => [8, 107, 112],
            Self::PaleGreen => [140, 204, 138],
            Self::PaleYellow => [236, 229, 132],
            Self::Tool1 => [255, 138, 0],
            Self::Tool2 => [0, 165, 223],
        }
    }
    pub const fn display_rgb(self) -> [u8; 3] {
        match self {
            Self::Gray => [0, 0, 0],
            Self::Blue => [26, 89, 255],
            Self::Red => [255, 31, 51],
            Self::Green => [51, 204, 77],
            Self::Yellow => [255, 217, 26],
            Self::Orange => [255, 115, 13],
            Self::Cyan => [26, 204, 230],
            Self::Magenta => [232, 0, 237],
            Self::Silver => [170, 170, 170],
            Self::Indigo => [34, 34, 203],
            Self::DarkRed => [174, 21, 21],
            Self::DarkGreen => [21, 128, 0],
            Self::Olive => [163, 170, 0],
            Self::Brown => [171, 96, 0],
            Self::Sky => [24, 181, 223],
            Self::Purple => [179, 64, 230],
            Self::LightGray => [187, 187, 187],
            Self::Slate => [104, 109, 136],
            Self::Rose => [170, 107, 121],
            Self::Royal => [63, 109, 218],
            Self::Mint => [64, 207, 135],
            Self::Sand => [219, 200, 174],
            Self::Coral => [248, 121, 74],
            Self::Pink => [243, 134, 184],
            Self::Lilac => [197, 140, 236],
            Self::Gold => [233, 182, 34],
            Self::Teal => [35, 150, 155],
            Self::DeepTeal => [8, 107, 112],
            Self::PaleGreen => [140, 204, 138],
            Self::PaleYellow => [236, 229, 132],
            Self::Tool1 => [255, 138, 0],
            Self::Tool2 => [0, 165, 223],
        }
    }
    pub fn processing_index(self) -> Option<u8> {
        Self::PROCESSING
            .iter()
            .position(|key| *key == self)
            .map(|index| index as u8)
    }
    pub const fn is_tool(self) -> bool {
        matches!(self, Self::Tool1 | Self::Tool2)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_keys_roundtrip_and_catalog_order_is_stable() {
        let names = [
            "Gray",
            "Blue",
            "Red",
            "Green",
            "Yellow",
            "Orange",
            "Cyan",
            "Magenta",
            "Silver",
            "Indigo",
            "Dark red",
            "Dark green",
            "Olive",
            "Brown",
            "Sky",
            "Purple",
            "Light gray",
            "Slate",
            "Rose",
            "Royal",
            "Mint",
            "Sand",
            "Coral",
            "Pink",
            "Lilac",
            "Gold",
            "Teal",
            "Deep teal",
            "Pale green",
            "Pale yellow",
            "T1",
            "T2",
        ];
        for (index, key) in PaletteKey::ALL.into_iter().enumerate() {
            assert_eq!(key.stable_name(), names[index]);
            assert_eq!(
                serde_json::from_str::<PaletteKey>(&serde_json::to_string(&key).unwrap()).unwrap(),
                key
            );
            assert_eq!(key.processing_index(), (index < 30).then_some(index as u8));
            assert_eq!(key.is_tool(), index >= 30);
        }
        assert!(serde_json::from_str::<PaletteKey>("\"C00\"").is_err());
    }
    #[test]
    fn display_overrides_are_explicit_not_identity_inference() {
        assert_eq!(PaletteKey::Blue.display_rgb(), [26, 89, 255]);
        assert_eq!(PaletteKey::Blue.swatch_rgb(), [23, 108, 255]);
        assert_eq!(PaletteKey::Gray.display_rgb(), [0, 0, 0]);
        assert_eq!(PaletteKey::Tool1.display_rgb(), [255, 138, 0]);
    }
}
