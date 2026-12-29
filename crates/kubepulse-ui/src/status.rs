//! Health read from status text, so the same word looks the same everywhere.
//! The text itself is always shown as received.

use gpui_kit::{
    App, Hsla, SharedString, Styled as _,
    component::{ActiveTheme as _, Sizable as _, tag::Tag},
    rems,
};

/// A status tag's text size, padding on each side, and border, which a table
/// also measures it by.
pub const TAG_TEXT_REMS: f32 = 0.625;
pub const TAG_PADDING_REMS: f32 = 0.375;
pub const TAG_BORDER: f32 = 1.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Success,
    Warning,
    Danger,
    Neutral,
}

impl Tone {
    /// Whichever is more severe, or this one if neither is.
    pub fn worst(self, other: Self) -> Self {
        let severity = |tone| match tone {
            Self::Success | Self::Neutral => 0,
            Self::Warning => 1,
            Self::Danger => 2,
        };
        if severity(other) > severity(self) {
            other
        } else {
            self
        }
    }
}

const SUCCESS: &[&str] = &[
    "running",
    "succeeded",
    "completed",
    "active",
    "bound",
    "available",
    "ready",
    "healthy",
];

const WARNING: &[&str] = &[
    "pending",
    "containercreating",
    "podinitializing",
    "terminating",
    "released",
    "unknown",
];

const DANGER: &[&str] = &[
    "failed",
    "error",
    "crashloopbackoff",
    "imagepullbackoff",
    "errimagepull",
    "createcontainerconfigerror",
    "oomkilled",
    "evicted",
    "lost",
];

pub fn status_tone(status: &str) -> Tone {
    let status = status.to_ascii_lowercase();
    let listed = |list: &[&str]| list.contains(&status.as_str());
    if listed(SUCCESS) {
        Tone::Success
    } else if listed(WARNING) {
        Tone::Warning
    } else if listed(DANGER) {
        Tone::Danger
    } else {
        Tone::Neutral
    }
}

/// Some condition types name a problem, so True is the bad answer.
fn names_a_problem(kind: &str) -> bool {
    kind.ends_with("Pressure") || ["NetworkUnavailable", "ReplicaFailure", "Failed"].contains(&kind)
}

pub fn condition_tone(kind: &str, status: &str) -> Tone {
    match (status, names_a_problem(kind)) {
        ("True", true) => Tone::Danger,
        ("False", true) | ("True", false) => Tone::Success,
        // A False such as Ready on a finished pod is often expected.
        ("False", false) | ("Unknown", _) => Tone::Warning,
        _ => Tone::Neutral,
    }
}

pub fn event_tone(kind: &str) -> Tone {
    match kind {
        "Warning" => Tone::Warning,
        _ => Tone::Neutral,
    }
}

/// The color of anything drawn in a tone that is not a tag.
pub fn tone_color(tone: Tone, cx: &App) -> Hsla {
    let theme = cx.theme();
    match tone {
        Tone::Success => theme.success,
        Tone::Warning => theme.warning,
        Tone::Danger => theme.danger,
        Tone::Neutral => theme.muted_foreground,
    }
}

pub fn tone_tag(tone: Tone) -> Tag {
    match tone {
        Tone::Success => Tag::success(),
        Tone::Warning => Tag::warning(),
        Tone::Danger => Tag::danger(),
        Tone::Neutral => Tag::secondary(),
    }
    .small()
}

pub fn status_tag(text: impl Into<SharedString>, tone: Tone) -> Tag {
    use gpui_kit::ParentElement as _;

    tone_tag(tone)
        .text_size(rems(TAG_TEXT_REMS))
        .px(rems(TAG_PADDING_REMS))
        .border(gpui_kit::px(TAG_BORDER))
        .child(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_status_has_its_tone() {
        for status in SUCCESS {
            assert_eq!(status_tone(status), Tone::Success, "{status}");
        }
        for status in WARNING {
            assert_eq!(status_tone(status), Tone::Warning, "{status}");
        }
        for status in DANGER {
            assert_eq!(status_tone(status), Tone::Danger, "{status}");
        }
    }

    #[test]
    fn statuses_match_in_any_case_and_unknown_words_stay_neutral() {
        assert_eq!(status_tone("CrashLoopBackOff"), Tone::Danger);
        assert_eq!(status_tone("RUNNING"), Tone::Success);
        assert_eq!(status_tone("Reticulating"), Tone::Neutral);
    }

    #[test]
    fn conditions_read_by_whether_their_type_names_a_problem() {
        assert_eq!(condition_tone("Ready", "True"), Tone::Success);
        assert_eq!(condition_tone("Ready", "False"), Tone::Warning);
        assert_eq!(condition_tone("DiskPressure", "False"), Tone::Success);
        assert_eq!(condition_tone("DiskPressure", "True"), Tone::Danger);
        assert_eq!(condition_tone("ReplicaFailure", "True"), Tone::Danger);
        assert_eq!(condition_tone("Ready", "Unknown"), Tone::Warning);
        assert_eq!(condition_tone("DiskPressure", "Unknown"), Tone::Warning);
    }

    #[test]
    fn warning_events_stand_out() {
        assert_eq!(event_tone("Warning"), Tone::Warning);
        assert_eq!(event_tone("Normal"), Tone::Neutral);
    }
}
