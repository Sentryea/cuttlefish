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
    use super::stereo;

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
