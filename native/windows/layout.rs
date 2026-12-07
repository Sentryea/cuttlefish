//! Select the fixed, original VB-CABLE pair from active WASAPI endpoints.

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CablePair {
    /// Playback endpoint accepting audio to send into the cable.
    pub render_uid: String,
    /// Recording endpoint supplying the other end of the cable.
    pub capture_uid: String,
}

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Render,
    Capture,
}

#[derive(Default)]
pub(super) struct CableScan {
    render: Vec<String>,
    capture: Vec<String>,
}

impl CableScan {
    pub fn endpoint(
        &mut self,
        direction: Direction,
        uid: String,
        name: &str,
        driver: Option<&str>,
    ) {
        let (port, matches) = match direction {
            Direction::Render => ("CABLE Input", &mut self.render),
            Direction::Capture => ("CABLE Output", &mut self.capture),
        };
        let (name, suffix) = name
            .trim()
            .split_once(" (")
            .map_or((name.trim(), None), |(name, rest)| {
                (name, rest.strip_suffix(')'))
            });
        let original_driver = |s: &str| s.trim().eq_ignore_ascii_case("VB-Audio Virtual Cable");
        if name.eq_ignore_ascii_case(port)
            && suffix.or(driver).is_some_and(original_driver)
            && !matches.contains(&uid)
        {
            matches.push(uid);
        }
    }

    pub fn pair(mut self) -> Result<Option<CablePair>, String> {
        if self.render.len() > 1 || self.capture.len() > 1 {
            return Err("检测到多个同名 VB-CABLE 端点，请在设备列表中手动选择输入和输出。".into());
        }
        Ok(self
            .render
            .pop()
            .zip(self.capture.pop())
            .map(|(render_uid, capture_uid)| CablePair {
                render_uid,
                capture_uid,
            }))
    }
}

/// Convert mono, stereo or the first pair of a multichannel stream in bounded blocks.
/// WASAPI supplies complete interleaved frames. The scratch buffer belongs to the caller.
pub(super) fn stereo<T: Copy>(
    input: &[T],
    channels: usize,
    scratch: &mut [f32],
    convert: impl Fn(T) -> f32,
    mut consume: impl FnMut(&[f32]),
) {
    let block = scratch.len() / 2;
    for chunk in input.chunks(block * channels) {
        let output = &mut scratch[..chunk.len() / channels * 2];
        for (frame, pair) in chunk.chunks_exact(channels).zip(output.chunks_exact_mut(2)) {
            pair[0] = convert(frame[0]);
            pair[1] = if channels == 1 {
                pair[0]
            } else {
                convert(frame[1])
            };
        }
        consume(output);
    }
}

#[cfg(test)]
mod tests {
    use super::{CableScan, Direction::*, *};

    #[test]
    fn render_is_input_and_capture_is_output_of_the_same_fixed_cable() {
        let mut scan = CableScan::default();
        scan.endpoint(
            Render,
            "out".into(),
            "CABLE Input (VB-Audio Virtual Cable)",
            None,
        );
        scan.endpoint(
            Capture,
            "in".into(),
            "CABLE Output",
            Some("VB-Audio Virtual Cable"),
        );
        assert_eq!(
            scan.pair().unwrap().unwrap(),
            CablePair {
                render_uid: "out".into(),
                capture_uid: "in".into()
            }
        );
    }

    #[test]
    fn incomplete_unrelated_reversed_or_ambiguous_cables_are_not_selected() {
        let mut scan = CableScan::default();
        scan.endpoint(
            Render,
            "out".into(),
            "CABLE Input (VB-Audio Virtual Cable)",
            None,
        );
        scan.endpoint(
            Capture,
            "wrong direction".into(),
            "CABLE Input (VB-Audio Virtual Cable)",
            None,
        );
        scan.endpoint(Capture, "other".into(), "CABLE Output (Other)", None);
        scan.endpoint(Capture, "bare".into(), "CABLE Output", None);
        scan.endpoint(
            Capture,
            "cable B".into(),
            "CABLE-B Output (VB-Audio Cable B)",
            None,
        );
        assert_eq!(scan.pair().unwrap(), None);
        let mut scan = CableScan::default();
        for id in ["first", "second"] {
            scan.endpoint(
                Capture,
                id.into(),
                "CABLE Output (VB-Audio Virtual Cable)",
                None,
            );
        }
        scan.endpoint(
            Render,
            "renderer".into(),
            "CABLE Input",
            Some("VB-Audio Virtual Cable"),
        );
        assert!(scan.pair().is_err());
    }

    #[test]
    fn front_pair_and_mono_stay_in_order_across_callback_chunks() {
        let mut got = Vec::new();
        let mut buf = [0.; 4];
        stereo(
            &[1, 2, 99, 3, 4, 99, 5, 6, 99],
            3,
            &mut buf,
            |v| v as f32,
            |s| got.extend_from_slice(s),
        );
        assert_eq!(got, [1., 2., 3., 4., 5., 6.]);
        got.clear();
        stereo(
            &[-1., 0., 1.],
            1,
            &mut buf,
            |v| v,
            |s| got.extend_from_slice(s),
        );
        assert_eq!(got, [-1., -1., 0., 0., 1., 1.]);
    }
}
