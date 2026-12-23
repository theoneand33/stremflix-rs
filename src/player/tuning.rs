//! Picture, buffering and audio passthrough options an mpv instance starts with.

/// mpv `brightness` and `contrast`; 0 leaves the picture as it is.
pub const PICTURE_RANGE: std::ops::RangeInclusive<i32> = -100..=100;

/// Most bytes read ahead of playback: label and mpv `demuxer-max-bytes` (0 = mpv's default).
pub const BUFFER_SIZES: [(&str, u64); 6] = [("Default (150 MB)", 0), ("50 MB", 50 << 20), ("300 MB", 300 << 20), ("500 MB", 500 << 20), ("1 GB", 1 << 30), ("2 GB", 2 << 30)];

/// Longest time read ahead of playback: label and mpv `cache-secs` (0 = until the buffer is full).
/// None is shorter than a minute: seek previews of a torrent wait until playback has 10 s to spare.
pub const READ_AHEADS: [(&str, u64); 5] = [("Until full", 0), ("1 minute", 60), ("2 minutes", 120), ("5 minutes", 300), ("10 minutes", 600)];

/// Read-ahead of the default buffer: enough to ride out a network hiccup without holding 150 MB of a stream that needs 60.
const READ_AHEAD: u64 = 60;

/// Bytes kept behind the playhead, for seeking back without a new request (mpv's default is 50 MB, plus whatever the read-ahead leaves unused).
const BACK_BUFFER: u64 = 32 << 20;

/// Formats sent undecoded: label and mpv `audio-spdif`. An optical link carries no E-AC3.
pub const PASSTHROUGHS: [(&str, &str); 3] = [("Off", ""), ("AC3, DTS", "ac3,dts"), ("AC3, DTS, E-AC3", "ac3,dts,eac3")];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tuning {
    pub brightness: i32,
    pub contrast: i32,
    /// One of [`BUFFER_SIZES`].
    pub buffer: u64,
    /// One of [`READ_AHEADS`], if chosen; see [`Tuning::read_ahead`].
    pub read_ahead: Option<u64>,
    /// One of [`PASSTHROUGHS`].
    pub passthrough: String,
    /// GLSL shader files, in the order they run.
    pub shaders: Vec<String>,
}

impl Tuning {
    /// The read-ahead in effect: as chosen, else whatever fills a chosen buffer size.
    pub fn read_ahead(&self) -> u64 {
        self.read_ahead.unwrap_or(if self.buffer == 0 { READ_AHEAD } else { 0 })
    }

    /// mpv options to start with; what is at mpv's default is left out.
    pub(super) fn options(&self) -> Vec<(String, String)> {
        let number = |k: &str, v: i64| (v != 0).then(|| (k.to_string(), v.to_string()));
        [
            number("demuxer-max-back-bytes", BACK_BUFFER as i64),
            Some(("demuxer-donate-buffer".into(), "no".into())),
            number("brightness", self.brightness.into()),
            number("contrast", self.contrast.into()),
            number("demuxer-max-bytes", self.buffer as i64),
            number("cache-secs", self.read_ahead() as i64),
            (!self.passthrough.is_empty()).then(|| ("audio-spdif".into(), self.passthrough.clone())),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// A shader path as typed in Settings, checked: an absolute path (a relative one would depend on the working directory) to a file.
pub fn shader_path(typed: &str) -> Result<String, String> {
    let p = typed.trim();
    if !std::path::Path::new(p).is_absolute() {
        return Err("shader path must be absolute".into());
    }
    if !std::path::Path::new(p).is_file() {
        return Err(format!("no such shader file: {p}"));
    }
    Ok(p.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_only_bound_the_buffers() {
        let opts = Tuning::default().options();
        let names: Vec<&str> = opts.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["demuxer-max-back-bytes", "demuxer-donate-buffer", "cache-secs"]);
        assert!(READ_AHEADS.iter().any(|c| c.1 == READ_AHEAD), "Settings can show the default");
    }

    #[test]
    fn a_chosen_buffer_size_fills_unless_a_read_ahead_is_chosen_too() {
        let secs = |buffer, read_ahead| Tuning { buffer, read_ahead, ..Default::default() }.options().into_iter().find(|o| o.0 == "cache-secs").map(|o| o.1);
        let size = BUFFER_SIZES[3].1;
        assert_eq!(secs(0, None).as_deref(), Some("60"));
        assert_eq!(secs(size, None), None);
        assert_eq!(secs(size, Some(120)).as_deref(), Some("120"));
        assert_eq!(secs(0, Some(0)), None);
    }

    #[test]
    fn mpv_accepts_every_choice() {
        super::super::load_mpv().unwrap();
        let picture = [*PICTURE_RANGE.start(), *PICTURE_RANGE.end()].map(|v| Tuning { brightness: v, contrast: v, ..Default::default() });
        let buffers = BUFFER_SIZES.map(|(_, buffer)| Tuning { buffer, ..Default::default() });
        let read_aheads = READ_AHEADS.map(|(_, read_ahead)| Tuning { read_ahead: Some(read_ahead), ..Default::default() });
        let passthroughs = PASSTHROUGHS.map(|(_, p)| Tuning { passthrough: p.into(), ..Default::default() });
        for t in picture.into_iter().chain(buffers).chain(read_aheads).chain(passthroughs) {
            let mpv = unsafe { super::super::mpv_create() };
            let res = super::super::init_mpv(mpv, &t.options());
            unsafe { super::super::mpv_terminate_destroy(mpv) };
            res.unwrap_or_else(|e| panic!("{t:?}: {e:#}"));
        }
    }

    #[test]
    fn shader_paths_must_be_absolute_files() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("crt.glsl");
        std::fs::write(&f, "").unwrap();
        let f = f.to_str().unwrap();
        assert_eq!(shader_path(&format!(" {f} ")).as_deref(), Ok(f));
        for bad in ["", "crt.glsl", dir.path().to_str().unwrap(), &format!("{f}x")] {
            assert!(shader_path(bad).is_err(), "{bad}");
        }
    }
}
