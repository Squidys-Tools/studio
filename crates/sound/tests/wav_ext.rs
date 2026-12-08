use sound::wav::{decode_wav_header, encode_wav};

fn decode_samples(bytes: &[u8], data_offset: usize) -> Vec<i32> {
    let mut samples = Vec::new();
    let mut i = data_offset;
    while i + 2 < bytes.len() {
        let unsigned =
            bytes[i] as i32 | ((bytes[i + 1] as i32) << 8) | ((bytes[i + 2] as i32) << 16);
        samples.push((unsigned << 8) >> 8);
        i += 3;
    }
    samples
}

fn data_offset_of(bytes: &[u8]) -> usize {
    bytes.len() - decode_wav_header(bytes).unwrap().data_length as usize
}

fn stereo(frames: usize) -> [Vec<f32>; 2] {
    let mut left = vec![0.0; frames];
    let mut right = vec![0.0; frames];
    for i in 0..frames {
        left[i] = (i as f64 / 20.0).sin() as f32 * 0.5;
        right[i] = (i as f64 / 30.0).cos() as f32 * 0.25;
    }
    [left, right]
}

#[test]
fn stereo_header_fields_describe_24_bit_pcm() {
    let frames = 1000usize;
    let [left, right] = stereo(frames);
    let bytes = encode_wav(&[&left, &right], 48000);
    let header = decode_wav_header(&bytes).unwrap();
    assert_eq!(header.format_tag, 1);
    assert_eq!(header.channels, 2);
    assert_eq!(header.sample_rate, 48000);
    assert_eq!(header.bits_per_sample, 24);
    assert_eq!(header.data_length as usize, frames * 2 * 3);
    assert_eq!(bytes.len(), 12 + 8 + 16 + 8 + frames * 2 * 3);
    assert_eq!(
        u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize,
        bytes.len() - 8
    );
    assert_eq!(
        u32::from_le_bytes(bytes[28..32].try_into().unwrap()),
        48000 * 2 * 3
    );
    assert_eq!(u16::from_le_bytes(bytes[32..34].try_into().unwrap()), 2 * 3);
    assert_eq!(header.channel_mask, 0);
    assert_eq!(data_offset_of(&bytes), 44);
}

#[test]
fn more_than_two_channels_use_extensible_with_mask_and_guid() {
    let frames = 1000usize;
    let silence = vec![0.0f32; frames];
    let channels: Vec<&[f32]> = (0..6).map(|_| &silence[..]).collect();
    let bytes = encode_wav(&channels, 48000);
    let header = decode_wav_header(&bytes).unwrap();
    assert_eq!(header.format_tag, 0xfffe);
    assert_eq!(header.channels, 6);
    assert_eq!(header.bits_per_sample, 24);
    assert_eq!(header.channel_mask, 0b111111);
    assert_eq!(header.data_length as usize, frames * 6 * 3);
    assert_eq!(u16::from_le_bytes(bytes[36..38].try_into().unwrap()), 22);
    assert_eq!(u16::from_le_bytes(bytes[38..40].try_into().unwrap()), 24);
    assert_eq!(
        &bytes[44..60],
        &[
            1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71
        ]
    );
    assert_eq!(data_offset_of(&bytes), 12 + 8 + 40 + 8);
}

#[test]
fn samples_round_trip_within_one_lsb_plus_dither() {
    let frames = 1000usize;
    let lsb = 1.0 / 8388608.0;
    let [left, right] = stereo(frames);
    let bytes = encode_wav(&[&left, &right], 48000);
    let samples = decode_samples(&bytes, data_offset_of(&bytes));
    assert_eq!(samples.len(), frames * 2);
    for frame in 0..frames {
        let l = samples[frame * 2] as f64 / 8388608.0;
        let r = samples[frame * 2 + 1] as f64 / 8388608.0;
        assert!((l - left[frame] as f64).abs() <= 2.0 * lsb);
        assert!((r - right[frame] as f64).abs() <= 2.0 * lsb);
    }
}

#[test]
fn interleaving_integer_steps_clamping_and_dither_behavior() {
    let left = vec![0.5f32; 8];
    let right = vec![-0.5f32; 8];
    let bytes = encode_wav(&[&left, &right], 48000);
    let samples = decode_samples(&bytes, data_offset_of(&bytes));
    for frame in 0..8 {
        assert!(samples[frame * 2] > 0);
        assert!(samples[frame * 2 + 1] < 0);
        assert!((samples[frame * 2] + samples[frame * 2 + 1]).abs() <= 2);
    }

    let lsb = 1.0 / 8388608.0;
    let steps = [-8388608, -4194304, -1, 0, 1, 4194304, 8388607];
    let input: Vec<f32> = steps.iter().map(|step| *step as f32 * lsb as f32).collect();
    let bytes = encode_wav(&[&input], 48000);
    let samples = decode_samples(&bytes, data_offset_of(&bytes));
    for (sample, step) in samples.iter().zip(steps) {
        assert!((*sample - step).abs() <= 1);
    }

    let input = vec![1.5f32, 1.0, 0.9999999, -1.0, -1.5];
    let bytes = encode_wav(&[&input], 48000);
    let samples = decode_samples(&bytes, data_offset_of(&bytes));
    for sample in &samples {
        assert!(*sample <= 8388607 && *sample >= -8388608);
    }
    assert!(samples[0] >= 8388606);
    assert!(samples[1] >= 8388606);
    assert!(samples[3] <= -8388607);
    assert!(samples[4] <= -8388607);

    let silence = vec![0.0f32; 500];
    let bytes = encode_wav(&[&silence], 48000);
    let samples = decode_samples(&bytes, data_offset_of(&bytes));
    assert!(samples.iter().all(|sample| sample.abs() <= 1));

    let mid = vec![0.37f32 * lsb as f32; 500];
    let bytes = encode_wav(&[&mid], 48000);
    let samples = decode_samples(&bytes, data_offset_of(&bytes));
    let distinct: std::collections::BTreeSet<_> = samples.iter().collect();
    assert!(distinct.len() >= 2);
    assert!(samples.iter().all(|sample| sample.abs() <= 1));
    let ones = samples.iter().filter(|sample| **sample == 1).count();
    let ratio = ones as f64 / samples.len() as f64;
    assert!(ratio > 0.2 && ratio < 0.5, "ratio {ratio}");
}

#[test]
fn decode_header_rejects_non_wav_input() {
    assert!(decode_wav_header(&vec![0; 64]).is_err());
    assert!(decode_wav_header(&vec![0; 10]).is_err());
}
