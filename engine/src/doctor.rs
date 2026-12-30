//! `volumutt doctor`: looks for the usual reasons why sound doesn't do what you expect. Only reads, and plays nothing.

use std::path::Path;

use serde::Serialize;

use crate::{apps, hal, mixer};

/// Other apps that also take over sound. Two of them on one app can fight or double the volume change.
const RIVALS: [&str; 9] = [
    "Audio Hijack",
    "Background Music",
    "Boom 3D",
    "eqMac",
    "FineTune",
    "Loopback",
    "mixbar",
    "SoundSource",
    "Splitwave",
];
const PLUGINS: &str = "/Library/Audio/Plug-Ins/HAL";

#[derive(Debug, Serialize)]
pub struct Finding {
    /// `false` when the user should take a look.
    pub ok: bool,
    pub text: String,
}

pub fn examine(settings: &Path) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut line = |ok: bool, text: &str| {
        found.push(Finding {
            ok,
            text: text.to_string(),
        });
    };

    match mixer::heard_before(settings) {
        Ok(true) => line(
            true,
            "Permission: Volumutt has heard your apps, so macOS allows it.",
        ),
        Ok(false) => line(
            false,
            "Permission: Volumutt has not heard an app yet. Play something and move its slider. If macOS doesn't ask, \
             allow Volumutt in System Settings > Privacy & Security > Screen & System Audio Recording.",
        ),
        Err(e) => line(
            false,
            &format!("Settings: {} can't be read ({e}).", settings.display()),
        ),
    }

    let devices = hal::output_devices();
    let default = hal::default_output().map(|d| d.uid).unwrap_or_default();
    if devices.is_empty() {
        line(false, "Outputs: none found.");
    }
    for d in devices {
        let mark = if d.uid == default { ", default" } else { "" };
        line(
            true,
            &format!(
                "Output: {} ({} Hz, {} channels{mark})",
                d.name, d.rate, d.out_channels
            ),
        );
    }

    let mut rivals: Vec<String> = hal::processes()
        .iter()
        .filter_map(|p| apps::owner(p.pid))
        .map(|o| o.name.clone())
        .filter(|n| RIVALS.iter().any(|r| r.eq_ignore_ascii_case(n)))
        .collect();
    rivals.sort();
    rivals.dedup();
    if rivals.is_empty() {
        line(
            true,
            "Conflicts: no other app that controls sound is running.",
        );
    }
    for r in rivals {
        line(
            false,
            &format!("Conflicts: {r} is running. Don't let both change the same app."),
        );
    }

    let mut plugins: Vec<String> = std::fs::read_dir(PLUGINS)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".driver"))
        .collect();
    plugins.sort();
    line(
        true,
        &if plugins.is_empty() {
            "Audio drivers: none installed besides Apple's.".to_string()
        } else {
            format!("Audio drivers installed: {}", plugins.join(", "))
        },
    );
    found
}
