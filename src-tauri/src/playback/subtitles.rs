//! Subtitle presentation (M15).
//!
//! The renderer is libmpv's own (libass): this module never draws a glyph. It
//! owns the *style the host chooses*, turns it into libmpv properties, and
//! publishes the zone subtitles occupy so the chat bubble stack can stay clear
//! of them.
//!
//! ## Authored subtitles win
//!
//! A film's ASS subtitles are a designed artifact: signs, positioning and
//! typesetting carry meaning. For ASS tracks only the scale is ours to change;
//! plain SRT/PGS tracks get the full style. Forcing a style over ASS would redecorate
//! the film, which is not what "improved subtitle presentation" means.

use serde::{Deserialize, Serialize};

/// Default fraction of the frame height the chat stack already reserves for
/// subtitles (`chat/bubbleQueue.ts`). Style changes scale it from here.
pub const BASE_SUBTITLE_ZONE: f32 = 0.15;

/// Which kind of subtitle track a source carries, which decides how much of the
/// host's style may be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubtitleFormat {
    /// Plain text (SRT/WebVTT/subrip) — the full style applies.
    Plain,
    /// ASS/SSA — authored styling is preserved; only scale and position apply.
    Ass,
    /// Bitmap (PGS/DVD) — the image is fixed; only position applies.
    Bitmap,
}

impl SubtitleFormat {
    /// Map libmpv's codec name for the selected track onto the styling rule.
    ///
    /// libmpv reports `subrip`, `ass`, `hdmv_pgs_subtitle` and friends; anything
    /// unrecognised is treated as plain text, which is the only case where
    /// overriding colour and weight cannot damage authored styling.
    pub fn from_codec(codec: &str) -> Self {
        match codec.trim().to_ascii_lowercase().as_str() {
            "ass" | "ssa" => SubtitleFormat::Ass,
            "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub" | "dvb_teletext" => {
                SubtitleFormat::Bitmap
            }
            _ => SubtitleFormat::Plain,
        }
    }

    /// Whether colour, outline and weight may be overridden.
    pub fn allows_full_style(self) -> bool {
        matches!(self, SubtitleFormat::Plain)
    }
}

/// The host's subtitle presentation settings. Every field is clamped on the way
/// in, so a settings file can never produce unreadable or frame-covering text.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleStyle {
    /// libmpv `sub-scale`: 0.6 (small) to 2.0 (large).
    pub font_scale: f32,
    /// libmpv `sub-pos`: distance of the text from the top of the frame, in
    /// percent. 100 is the usual bottom placement.
    pub position_percent: f32,
    /// Opacity of the backing box, 0.0 (none) to 0.9 (opaque).
    pub background_opacity: f32,
    /// libmpv `sub-border-size`: outline thickness in pixels.
    pub outline: f32,
    /// Bold text.
    pub bold: bool,
}

impl Default for SubtitleStyle {
    fn default() -> Self {
        Self {
            font_scale: 1.0,
            position_percent: 100.0,
            background_opacity: 0.45,
            outline: 2.5,
            bold: false,
        }
    }
}

impl SubtitleStyle {
    /// The style a settings form is allowed to produce.
    pub fn clamped(self) -> Self {
        Self {
            font_scale: self.font_scale.clamp(0.6, 2.0),
            position_percent: self.position_percent.clamp(60.0, 100.0),
            background_opacity: self.background_opacity.clamp(0.0, 0.9),
            outline: self.outline.clamp(0.0, 6.0),
            bold: self.bold,
        }
    }

    /// Whether the style is inside the range a form may produce.
    pub fn is_valid(self) -> bool {
        self == self.clamped()
    }

    /// libmpv `sub-back-color` as `#AARRGGBB` (mpv's colour form).
    pub fn back_color(&self) -> String {
        let alpha = (self.background_opacity.clamp(0.0, 0.9) * 255.0).round() as u32;
        format!("#{:02X}000000", alpha)
    }

    /// The libmpv properties for a track of this format.
    ///
    /// Order is stable so a test can assert it and a caller can apply it as-is.
    pub fn mpv_properties(&self, format: SubtitleFormat) -> Vec<(String, String)> {
        let style = self.clamped();
        let mut properties = vec![
            ("sub-scale".to_string(), format!("{:.2}", style.font_scale)),
            (
                "sub-pos".to_string(),
                format!("{:.0}", style.position_percent),
            ),
        ];
        if format.allows_full_style() {
            properties.push(("sub-back-color".to_string(), style.back_color()));
            properties.push((
                "sub-border-size".to_string(),
                format!("{:.1}", style.outline),
            ));
            properties.push((
                "sub-bold".to_string(),
                if style.bold {
                    "yes".to_string()
                } else {
                    "no".to_string()
                },
            ));
        }
        properties
    }

    /// The fraction of the frame height subtitles cover at this scale, for the
    /// chat bubble stack to avoid. Clamped so a large style cannot swallow the
    /// picture.
    pub fn zone_fraction(&self) -> f32 {
        (BASE_SUBTITLE_ZONE * self.clamped().font_scale).clamp(0.08, 0.30)
    }
}

/// What the room is currently showing, so the UI stops guessing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitlePresentation {
    pub active: bool,
    pub format: Option<SubtitleFormat>,
    pub language: Option<String>,
    pub style: SubtitleStyle,
}

impl SubtitlePresentation {
    pub fn none(style: SubtitleStyle) -> Self {
        Self {
            active: false,
            format: None,
            language: None,
            style: style.clamped(),
        }
    }

    pub fn showing(format: SubtitleFormat, language: Option<String>, style: SubtitleStyle) -> Self {
        Self {
            active: true,
            format: Some(format),
            language,
            style: style.clamped(),
        }
    }

    /// The reserved band the chat stack uses. Zero when nothing is showing.
    pub fn zone_fraction(&self) -> f32 {
        if self.active {
            self.style.zone_fraction()
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_style_is_libmpv_plain_and_readable() {
        let style = SubtitleStyle::default();
        assert!(style.is_valid());
        assert_eq!(style.font_scale, 1.0);
        assert_eq!(style.position_percent, 100.0);
        assert!((style.zone_fraction() - BASE_SUBTITLE_ZONE).abs() < f32::EPSILON);
    }

    #[test]
    fn a_style_outside_the_safe_range_is_clamped_not_rejected() {
        let wild = SubtitleStyle {
            font_scale: 9.0,
            position_percent: 250.0,
            background_opacity: 4.0,
            outline: 40.0,
            bold: true,
        };
        let clamped = wild.clamped();
        assert_eq!(clamped.font_scale, 2.0);
        assert_eq!(clamped.position_percent, 100.0);
        assert_eq!(clamped.background_opacity, 0.9);
        assert_eq!(clamped.outline, 6.0);
        assert!(clamped.bold);

        let tiny = SubtitleStyle {
            font_scale: 0.1,
            ..SubtitleStyle::default()
        }
        .clamped();
        assert_eq!(tiny.font_scale, 0.6);
    }

    #[test]
    fn plain_subtitles_get_the_whole_style() {
        let style = SubtitleStyle {
            font_scale: 1.5,
            outline: 3.0,
            bold: true,
            ..SubtitleStyle::default()
        };
        let properties = style.mpv_properties(SubtitleFormat::Plain);
        let keys: Vec<&str> = properties.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "sub-scale",
                "sub-pos",
                "sub-back-color",
                "sub-border-size",
                "sub-bold"
            ]
        );
        assert_eq!(properties[0].1, "1.50");
        assert_eq!(properties[4].1, "yes");
    }

    #[test]
    fn authored_ass_keeps_its_colour_outline_and_weight() {
        let style = SubtitleStyle {
            font_scale: 1.3,
            bold: true,
            outline: 5.0,
            ..SubtitleStyle::default()
        };
        let properties = style.mpv_properties(SubtitleFormat::Ass);
        let keys: Vec<&str> = properties.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, vec!["sub-scale", "sub-pos"]);
    }

    #[test]
    fn bitmap_subtitles_are_only_moved_not_restyled() {
        let style = SubtitleStyle {
            font_scale: 0.8,
            position_percent: 80.0,
            ..SubtitleStyle::default()
        };
        let properties = style.mpv_properties(SubtitleFormat::Bitmap);
        assert_eq!(properties[0], ("sub-scale".to_string(), "0.80".to_string()));
        assert_eq!(properties[1], ("sub-pos".to_string(), "80".to_string()));
        assert!(!properties.iter().any(|(key, _)| key == "sub-bold"));
    }

    #[test]
    fn the_backing_box_opacity_becomes_an_mpv_alpha() {
        assert_eq!(
            SubtitleStyle {
                background_opacity: 0.0,
                ..SubtitleStyle::default()
            }
            .back_color(),
            "#00000000"
        );
        assert_eq!(
            SubtitleStyle {
                background_opacity: 1.0,
                ..SubtitleStyle::default()
            }
            .back_color(),
            "#E6000000",
            "opacity clamps at 0.9, which is 230 (0xE6) of 255"
        );
    }

    #[test]
    fn a_larger_style_reserves_a_wider_chat_zone_but_never_the_whole_frame() {
        let small = SubtitleStyle {
            font_scale: 0.6,
            ..SubtitleStyle::default()
        };
        let large = SubtitleStyle {
            font_scale: 2.0,
            ..SubtitleStyle::default()
        };
        assert!(large.zone_fraction() > small.zone_fraction());
        assert!(large.zone_fraction() <= 0.30);
        assert!(small.zone_fraction() >= 0.08);
    }

    #[test]
    fn no_active_track_reserves_no_zone() {
        let presentation = SubtitlePresentation::none(SubtitleStyle::default());
        assert!(!presentation.active);
        assert_eq!(presentation.zone_fraction(), 0.0);

        let showing = SubtitlePresentation::showing(
            SubtitleFormat::Plain,
            Some("en".to_string()),
            SubtitleStyle {
                font_scale: 1.2,
                ..SubtitleStyle::default()
            },
        );
        assert!(showing.active);
        assert!(showing.zone_fraction() > 0.0);
    }
}
