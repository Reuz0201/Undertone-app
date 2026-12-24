//! Декодирование файла или ещё качающегося потока в стерео f32 (symphonia: mp3, flac, aac, alac, ogg, wav).
use super::Flow;
use crate::cache::{Download, Growing};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

pub struct TrackSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    buf: Option<(SampleBuffer<f32>, SignalSpec, u64)>,
    pub rate: u32,
    pub duration: f64,
    live: Option<(Arc<Download>, Arc<AtomicU64>, u64)>,
    /// Перемотка туда, что ещё не скачано: выполнится, когда данные появятся.
    pending_seek: Option<f64>,
    /// Секунда, с которой идёт следующий прочитанный кусок (уточняется после перемотки).
    pub jumped_to: Option<f64>,
    flac: bool,
    errors: u32,
}

impl TrackSource {
    pub fn file(path: &Path, hint_secs: f64) -> Result<Self, String> {
        let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        Self::new(Box::new(f), path, hint_secs, None)
    }
    /// Поток идущей закачки. MP4 так не играет: его оглавление часто в конце файла.
    pub fn live(d: Arc<Download>, hint_secs: f64) -> Result<Self, String> {
        let g = Growing::open(d.clone()).map_err(|e| e.to_string())?;
        let flac = d.path.extension().is_some_and(|e| e == "flac");
        let guard = if flac { 96 << 10 } else { 24 << 10 };
        let live = Some((d.clone(), g.read_pos.clone(), guard));
        Self::new(Box::new(g), &d.path.clone(), hint_secs, live)
    }
    fn new(src: Box<dyn MediaSource>, path: &Path, hint_secs: f64, live: Option<(Arc<Download>, Arc<AtomicU64>, u64)>) -> Result<Self, String> {
        let mut hint = Hint::new();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("mp3").to_lowercase();
        hint.with_extension(&ext);
        let mss = MediaSourceStream::new(src, Default::default());
        let fmt = FormatOptions { enable_gapless: true, ..Default::default() };
        let probed = symphonia::default::get_probe().format(&hint, mss, &fmt, &MetadataOptions::default()).map_err(|e| e.to_string())?;
        let format = probed.format;
        let t = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("в файле нет звука")?;
        let p = &t.codec_params;
        let decoder = symphonia::default::get_codecs().make(p, &DecoderOptions::default()).map_err(|e| e.to_string())?;
        let exact = p.n_frames.zip(p.time_base).map(|(n, tb)| {
            let t = tb.calc_time(n);
            t.seconds as f64 + t.frac
        });
        let duration = match exact {
            // у MP3 без заголовка Xing длина — прикидка по битрейту: верим сервису, если он её знает
            Some(d) if hint_secs <= 0.0 || (d - hint_secs).abs() < 3.0 => d,
            _ if hint_secs > 0.0 => hint_secs,
            d => d.unwrap_or(0.0),
        };
        let (track, rate) = (t.id, p.sample_rate.unwrap_or(44100));
        Ok(TrackSource { format, decoder, track, buf: None, rate, duration, live, pending_seek: None, jumped_to: None, flac: ext == "flac", errors: 0 })
    }

    pub fn buffered(&self) -> f64 {
        self.live.as_ref().map(|(d, ..)| d.fraction()).unwrap_or(1.0)
    }
    fn starved(&self) -> bool {
        self.live.as_ref().is_some_and(|(d, pos, guard)| {
            !d.done() && d.failed().is_none() && d.written().saturating_sub(pos.load(Ordering::Relaxed)) < *guard
        })
    }
    fn can_seek(&self, secs: f64) -> bool {
        match &self.live {
            Some((d, ..)) if !d.done() => !self.flac && self.duration > 0.0 && secs / self.duration + 0.02 < d.fraction(),
            _ => true,
        }
    }

    pub fn seek(&mut self, secs: f64) {
        let secs = secs.clamp(0.0, (self.duration - 0.2).max(0.0));
        if !self.can_seek(secs) {
            self.pending_seek = Some(secs);
            return;
        }
        self.pending_seek = None;
        let time = Time::new(secs as u64, secs.fract());
        match self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track) }) {
            Ok(to) => {
                self.decoder.reset();
                // декодер отдаёт с начала пакета — лишнее до нужной точки отрежется по времени
                let real = to.actual_ts as f64 / self.rate as f64;
                self.jumped_to = Some(if (real - secs).abs() < 2.0 { real } else { secs });
            }
            Err(e) => crate::util::warn(format!("Перемотка не удалась: {e}")),
        }
    }

    /// Добавляет в out следующий кусок (стерео). Err — файл битый или закачка оборвалась насовсем.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<Flow, String> {
        if let Some(s) = self.pending_seek {
            if !self.can_seek(s) {
                if let Some(e) = self.live.as_ref().and_then(|(d, ..)| d.failed()) {
                    return Err(e);
                }
                return Ok(Flow::Starved);
            }
            self.seek(s);
        }
        if self.starved() {
            return Ok(Flow::Starved);
        }
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(Flow::End),
                Err(Error::ResetRequired) => return Ok(Flow::End),
                Err(e) => return Err(self.live.as_ref().and_then(|(d, ..)| d.failed()).unwrap_or_else(|| e.to_string())),
            };
            if packet.track_id() != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(a) => {
                    self.errors = 0;
                    if a.frames() == 0 {
                        continue;
                    }
                    let (spec, cap) = (*a.spec(), a.capacity() as u64);
                    if !self.buf.as_ref().is_some_and(|b| b.1 == spec && b.2 >= cap) {
                        self.buf = Some((SampleBuffer::new(cap, spec), spec, cap));
                    }
                    let b = &mut self.buf.as_mut().expect("только что создан").0;
                    b.copy_interleaved_ref(a);
                    to_stereo(b.samples(), spec.channels.count(), out);
                    return Ok(Flow::More);
                }
                // битый кадр (обычно сразу после перемотки) пропускаем
                Err(Error::DecodeError(_)) if self.errors < 200 => self.errors += 1,
                Err(Error::IoError(_)) if self.errors < 200 => self.errors += 1,
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

fn to_stereo(s: &[f32], ch: usize, out: &mut Vec<f32>) {
    match ch {
        1 => out.extend(s.iter().flat_map(|x| [*x, *x])),
        2 => out.extend_from_slice(s),
        // 5.1: центр и тылы — в обе стороны потише, сабвуфер отбрасываем
        _ => out.extend(s.chunks_exact(ch).flat_map(|f| {
            let c = f[2] * 0.707;
            let (bl, br) = if ch >= 6 { (f[4] * 0.6, f[5] * 0.6) } else { (0.0, 0.0) };
            [(f[0] + c + bl) * 0.6, (f[1] + c + br) * 0.6]
        })),
    }
}

/// Моно с частотой rate для анализа. None — слишком длинный (сет, подкаст) или не раскодировался.
pub fn decode_mono(path: &Path, rate: u32, max_secs: f64) -> Option<Vec<f32>> {
    let mut s = TrackSource::file(path, 0.0).ok()?;
    if s.duration > max_secs {
        return None;
    }
    let mut rs = super::resample::Sinc::new(s.rate as f64 / rate as f64);
    let mut out: Vec<f32> = Vec::with_capacity((s.duration.max(10.0) * rate as f64) as usize + rate as usize);
    let mut chunk = vec![];
    let mut stereo = vec![0f32; 8192];
    loop {
        chunk.clear();
        let end = !matches!(s.read(&mut chunk), Ok(Flow::More));
        rs.push(&chunk);
        if end {
            rs.finish();
        }
        loop {
            let n = rs.pull(&mut stereo);
            out.extend(stereo[..n * 2].chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5));
            if n < stereo.len() / 2 {
                break;
            }
        }
        if out.len() as f64 > max_secs * rate as f64 {
            return None;
        }
        if end {
            return Some(out).filter(|o| !o.is_empty());
        }
    }
}
