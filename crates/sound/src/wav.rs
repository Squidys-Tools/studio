// 24-bit little-endian PCM WAV, interleaved, with fixed-seed TPDF dither of ±1 LSB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WavHeader {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub data_length: u32,
    pub format_tag: u16,
    pub channel_mask: u32,
}

fn dither_noise() -> impl FnMut() -> f64 {
    let mut state = 0x9e3779b9u32;
    let mut uniform = move || {
        state = state.wrapping_add(0x6d2b79f5);
        let mut z = state;
        z = (z ^ (z >> 15)).wrapping_mul(z | 1);
        z ^= z.wrapping_add((z ^ (z >> 7)).wrapping_mul(z | 61));
        ((z ^ (z >> 14)) as u32) as f64 / 4294967296.0
    };
    move || uniform() - uniform()
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

pub fn encode_wav(channels: &[&[f32]], sample_rate: u32) -> Vec<u8> {
    let count = channels.len();
    let frames = channels.first().map_or(0, |c| c.len());
    let data_length = frames * count * 3;
    let extensible = count > 2;
    let fmt_length = if extensible { 40 } else { 16 };
    let total_length = 12 + 8 + fmt_length + 8 + data_length;
    let mut bytes = vec![0u8; total_length];
    let riff_length = (total_length - 8) as u32;
    let mut put =
        |offset: usize, data: &[u8]| bytes[offset..offset + data.len()].copy_from_slice(data);
    put(0, b"RIFF");
    put(4, &riff_length.to_le_bytes());
    put(8, b"WAVE");
    put(12, b"fmt ");
    put(16, &(fmt_length as u32).to_le_bytes());
    put(
        20,
        &(if extensible { 0xfffeu16 } else { 1u16 }).to_le_bytes(),
    );
    put(22, &(count as u16).to_le_bytes());
    put(24, &sample_rate.to_le_bytes());
    put(28, &(sample_rate * count as u32 * 3).to_le_bytes());
    put(32, &(count as u16 * 3).to_le_bytes());
    put(34, &24u16.to_le_bytes());
    if extensible {
        put(36, &22u16.to_le_bytes());
        put(38, &24u16.to_le_bytes());
        let mask = if count < 32 { (1u32 << count) - 1 } else { 0 };
        put(40, &mask.to_le_bytes());
        put(
            44,
            &[
                1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71,
            ],
        );
    }
    let data_offset = 12 + 8 + fmt_length;
    put(data_offset, b"data");
    put(data_offset + 4, &(data_length as u32).to_le_bytes());
    let mut byte = data_offset + 8;
    let mut dither = dither_noise();
    for frame in 0..frames {
        for channel in channels {
            let mut x = channel[frame] as f64;
            if x.is_nan() {
                x = 0.0
            }
            if x < -1.0 {
                x = -1.0
            } else if x >= 1.0 {
                x = 1.0 - 2f64.powi(-23)
            }
            let mut quantized = js_round(x * 8388608.0 + dither()) as i32;
            quantized = quantized.clamp(-8388608, 8388607);
            let unsigned = if quantized < 0 {
                quantized + 16777216
            } else {
                quantized
            } as u32;
            bytes[byte] = (unsigned & 0xff) as u8;
            bytes[byte + 1] = ((unsigned >> 8) & 0xff) as u8;
            bytes[byte + 2] = ((unsigned >> 16) & 0xff) as u8;
            byte += 3;
        }
    }
    bytes
}

fn u16le(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}
fn u32le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Parses the RIFF/fmt/data layout of a WAV produced by `encode_wav`.
pub fn decode_wav_header(bytes: &[u8]) -> Result<WavHeader, String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("wav header: not a RIFF/WAVE file".into());
    }
    if &bytes[12..16] != b"fmt " {
        return Err("wav header: fmt chunk missing".into());
    }
    let fmt_length = u32le(bytes, 16) as usize;
    let format_tag = u16le(bytes, 20);
    let mut offset = 20 + fmt_length;
    while offset + 8 <= bytes.len() && &bytes[offset..offset + 4] != b"data" {
        offset += 8 + u32le(bytes, offset + 4) as usize;
    }
    if offset + 8 > bytes.len() || &bytes[offset..offset + 4] != b"data" {
        return Err("wav header: data chunk missing".into());
    }
    Ok(WavHeader {
        channels: u16le(bytes, 22),
        sample_rate: u32le(bytes, 24),
        bits_per_sample: u16le(bytes, 34),
        data_length: u32le(bytes, offset + 4),
        format_tag,
        channel_mask: if format_tag == 0xfffe {
            u32le(bytes, 40)
        } else {
            0
        },
    })
}
