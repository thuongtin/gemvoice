//! Optional ducking: lowers the system output volume while recording and
//! restores it afterwards, through AppleScript's `output volume`.

use std::process::Command;

fn osascript(script: &str) -> Option<String> {
    let out = Command::new("/usr/bin/osascript").args(["-e", script]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Current output volume (0-100), when it can be read.
pub fn output_volume() -> Option<u8> {
    osascript("output volume of (get volume settings)")?.parse::<u8>().ok()
}

/// Sets the output volume (0-100).
pub fn set_output_volume(volume: u8) -> bool {
    osascript(&format!("set volume output volume {}", volume.min(100))).is_some()
}

/// The volume to duck to: `percent` of the current one.
pub fn ducked(current: u8, percent: u8) -> u8 {
    ((u16::from(current) * u16::from(percent.min(100))) / 100) as u8
}

/// Restores the saved volume on drop.
#[derive(Debug)]
pub struct Duck {
    saved: Option<u8>,
}

impl Duck {
    /// Lowers the volume to `percent` of its current value.
    pub fn begin(percent: u8) -> Duck {
        let saved = output_volume();
        if let Some(current) = saved {
            set_output_volume(ducked(current, percent));
        }
        Duck { saved }
    }
}

impl Drop for Duck {
    fn drop(&mut self) {
        if let Some(volume) = self.saved {
            set_output_volume(volume);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ducked;

    #[test]
    fn ducked_volume() {
        assert_eq!(ducked(80, 30), 24);
        assert_eq!(ducked(100, 250), 100);
        assert_eq!(ducked(0, 30), 0);
    }
}
