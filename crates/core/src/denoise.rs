//! "Clean sound": removes background noise from speech with DeepFilterNet 3.
//!
//! Works on raw 48 kHz mono 32-bit float samples (what `ffmpeg -f f32le -ac 1 -ar 48000` writes),
//! streaming from one file to another so long recordings don't need much memory.


/// Sample rate the model works at.
pub const SAMPLE_RATE: u32 = 48_000;

/// Whether this build can clean audio.
pub fn available() -> bool {
    cfg!(feature = "denoise")
}

/// Samples per waveform peak (100 ms).
pub const PEAK_WINDOW: usize = SAMPLE_RATE as usize / 10;

/// Loudness of a window of samples as 0-255 (-60 dBFS or quieter is 0, full scale is 255).
fn level(sum_sq: f64, n: usize) -> u8 {
    if n == 0 {
        return 0;
    }
    let rms = (sum_sq / n as f64).sqrt().max(1e-9);
    let db = 20.0 * rms.log10();
    (((db + 60.0) / 60.0).clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Reads raw samples (f32le, 48 kHz, mono) from `input` and writes the cleaned samples, same
/// format and length, to `output`. Returns the input's loudness per 100 ms for the editor's
/// waveform. Blocking and CPU-heavy: call it from `spawn_blocking`.
#[cfg(feature = "denoise")]
pub fn clean_stream(input: impl std::io::Read, output: impl std::io::Write) -> anyhow::Result<Vec<u8>> {
    use std::io::{BufReader, BufWriter, Read, Write};

    use df::tract::{DfParams, DfTract, RuntimeParams};
    use ndarray::Array2;

    let mut model = DfTract::new(DfParams::default(), &RuntimeParams::default_with_ch(1))?;
    anyhow::ensure!(model.sr == SAMPLE_RATE as usize, "unexpected model sample rate {}", model.sr);
    let hop = model.hop_size;
    // The output lags the input by this many samples; drop them so the sound stays in sync.
    let delay = model.fft_size - model.hop_size + model.lookahead * model.hop_size;

    let mut reader = BufReader::with_capacity(1 << 16, input);
    let mut writer = BufWriter::with_capacity(1 << 16, output);
    let mut noisy = Array2::<f32>::zeros((1, hop));
    let mut enh = Array2::<f32>::zeros((1, hop));
    let mut bytes = vec![0u8; hop * 4];
    let (mut total_in, mut written, mut to_skip) = (0usize, 0usize, delay);
    let (mut peaks, mut win_sum, mut win_n) = (Vec::new(), 0f64, 0usize);
    let mut padding = 0usize;
    loop {
        // One hop of samples; after the end, silence until the delayed tail is out.
        let n = if padding > 0 { 0 } else { read_full(&mut reader, &mut bytes)? } / 4;
        bytes[n * 4..].fill(0);
        total_in += n;
        if n < hop {
            padding += hop - n;
        }
        for (i, s) in noisy.iter_mut().enumerate() {
            let b = &bytes[i * 4..i * 4 + 4];
            *s = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            if i < n {
                win_sum += (*s as f64) * (*s as f64);
                win_n += 1;
                if win_n == PEAK_WINDOW {
                    peaks.push(level(win_sum, win_n));
                    (win_sum, win_n) = (0.0, 0);
                }
            }
        }
        model.process(noisy.view(), enh.view_mut())?;
        for &s in enh.iter() {
            if to_skip > 0 {
                to_skip -= 1;
            } else if written < total_in {
                writer.write_all(&s.clamp(-1.0, 1.0).to_le_bytes())?;
                written += 1;
            }
        }
        if padding > 0 && (written >= total_in || padding > delay + hop) {
            break;
        }
    }
    if win_n > 0 {
        peaks.push(level(win_sum, win_n));
    }
    writer.flush()?;
    return Ok(peaks);

    fn read_full(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            match r.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(k) => filled += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }
}

#[cfg(not(feature = "denoise"))]
pub fn clean_stream(_input: impl std::io::Read, _output: impl std::io::Write) -> anyhow::Result<Vec<u8>> {
    anyhow::bail!("this build can't clean audio (built without the denoise feature)")
}

#[cfg(all(test, feature = "denoise"))]
mod tests {
    use super::*;

    /// A 440 Hz tone that comes and goes, buried in hiss: the hiss should mostly go, the length
    /// must stay exactly the same, and there's one waveform value per 100 ms.
    #[test]
    fn cleans_noise_and_keeps_length() {
        let n = SAMPLE_RATE as usize * 3 / 2 + 123;
        let mut seed = 12345u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.2
        };
        let samples: Vec<f32> = (0..n).map(|_| noise()).collect();
        let input: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = Vec::new();
        let peaks = clean_stream(&input[..], &mut out).unwrap();
        assert_eq!(out.len(), input.len());
        assert_eq!(peaks.len(), n.div_ceil(PEAK_WINDOW));
        let energy = |b: &[u8]| b.chunks(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]).powi(2) as f64).sum::<f64>();
        // Skip the first half second while the model settles.
        let skip = SAMPLE_RATE as usize / 2 * 4;
        assert!(energy(&out[skip..]) < energy(&input[skip..]) * 0.25, "noise wasn't reduced");
    }
}
