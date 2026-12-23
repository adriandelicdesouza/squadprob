//! The short two-note sound of the enemy vehicle board (#247), made here so no file ships with the app.

#[cfg(any(windows, test))]
const RATE: u32 = 22_050;

/// Two rising notes, a third of a second in all, as a mono 16-bit WAV.
#[cfg(any(windows, test))]
fn wav() -> Vec<u8> {
    const NOTE_S: f32 = 0.17;
    let n = (RATE as f32 * NOTE_S) as usize;
    let mut pcm: Vec<u8> = Vec::with_capacity(n * 4);
    for hz in [660.0f32, 990.0] {
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            // fade both ends, or the note starts and stops with a click
            let env = (t / 0.008).min((NOTE_S - t) / 0.06).clamp(0.0, 1.0);
            let s = (t * hz * std::f32::consts::TAU).sin() * env * 0.35;
            pcm.extend(((s * i16::MAX as f32) as i16).to_le_bytes());
        }
    }
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend(b"RIFF");
    out.extend((36 + pcm.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes()); // PCM
    out.extend(1u16.to_le_bytes()); // one channel
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend((pcm.len() as u32).to_le_bytes());
    out.extend(pcm);
    out
}

/// Play it without waiting for it to end. Silent on platforms other than Windows.
pub fn play() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
        // Windows reads the buffer while it plays, so it has to stay where it is
        static WAV: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let w = WAV.get_or_init(wav);
        unsafe { PlaySoundW(w.as_ptr().cast(), std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_wav_header_matches_its_data() {
        let w = super::wav();
        let u32_at = |i: usize| u32::from_le_bytes(w[i..i + 4].try_into().unwrap()) as usize;
        assert_eq!((&w[0..4], &w[8..16], &w[36..40]), (&b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
        assert_eq!((u32_at(4), u32_at(40)), (w.len() - 8, w.len() - 44));
        let peak = w[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs()).max().unwrap();
        assert!(peak > 8_000 && peak < 16_000, "{peak}");
    }
}
