//! The PC's speaker volume, set directly through Core Audio: about a
//! millisecond, no keys, and "mute" means mute (a media key only toggles).

use anyhow::{bail, Result};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

#[cfg(test)]
mod tests {
    use super::*;

    /// Sets the volume to what it already is, so nothing audible changes.
    #[test]
    #[ignore = "needs a sound device"]
    fn setting_the_current_level_is_fast() {
        let v: IAudioEndpointVolume = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            all.GetDefaultAudioEndpoint(eRender, eMultimedia).unwrap().Activate(CLSCTX_ALL, None).unwrap()
        };
        let (level, muted) = unsafe { (v.GetMasterVolumeLevelScalar().unwrap(), v.GetMute().unwrap()) };
        let pct = (level * 100.0).round() as u8;
        let t = std::time::Instant::now();
        let said = set(&pct.to_string()).unwrap();
        println!("{said} in {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);
        unsafe {
            v.SetMasterVolumeLevelScalar(level, std::ptr::null()).unwrap();
            v.SetMute(muted.as_bool(), std::ptr::null()).unwrap();
        }
        assert_eq!(said, format!("volume {pct}%"));
    }
}

/// `up`, `down`, `mute`, `unmute` or a percentage `0`-`100`.
pub fn set(action: &str) -> Result<String> {
    unsafe {
        // Already initialized (in any mode) is fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let vol: IAudioEndpointVolume = all.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
        let null = std::ptr::null();
        let to = match action {
            "mute" | "unmute" => {
                vol.SetMute(action == "mute", null)?;
                return Ok(if action == "mute" { "sound muted" } else { "sound on" }.into());
            }
            "up" => vol.GetMasterVolumeLevelScalar()? + 0.1,
            "down" => vol.GetMasterVolumeLevelScalar()? - 0.1,
            n => match n.parse::<u8>() {
                Ok(p) if p <= 100 => p as f32 / 100.0,
                _ => bail!("volume needs up, down, mute, unmute or 0-100"),
            },
        };
        vol.SetMasterVolumeLevelScalar(to.clamp(0.0, 1.0), null)?;
        if action != "down" {
            vol.SetMute(false, null)?;
        }
        Ok(format!("volume {:.0}%", vol.GetMasterVolumeLevelScalar()? * 100.0))
    }
}
