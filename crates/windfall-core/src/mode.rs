use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Plan and show, post nothing.
    #[default]
    DryRun,
    /// Act through UI Automation and posted messages; the pointer never moves.
    Background,
    /// Real mouse and keyboard (SendInput). Opt-in.
    Drive,
    /// Explain, point and draw only.
    Guide,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::DryRun, Mode::Background, Mode::Drive, Mode::Guide];

    /// Does this mode change anything on the computer?
    pub fn acts(self) -> bool {
        matches!(self, Mode::Background | Mode::Drive)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::DryRun => "dry-run",
            Mode::Background => "background",
            Mode::Drive => "drive",
            Mode::Guide => "guide",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::DryRun => "Dry-run",
            Mode::Background => "Background",
            Mode::Drive => "Drive",
            Mode::Guide => "Guide",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Mode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "dry-run" | "dry" | "dryrun" | "plan" => Ok(Mode::DryRun),
            "background" | "bg" => Ok(Mode::Background),
            "drive" | "live" => Ok(Mode::Drive),
            "guide" | "teach" => Ok(Mode::Guide),
            o => Err(format!("unknown mode {o:?} (dry-run, background, drive, guide)")),
        }
    }
}
