//! Дека: один трек со своей скоростью, позицией и каналом микшера.
use super::filters::Strip;
use super::resample::Sinc;
use super::source::TrackSource;
use super::stretch::Stretch;
use super::Flow;

pub struct Deck {
    pub src: TrackSource,
    /// Чем отличить трек для приложения (id).
    pub key: String,
    pub gain: f32,
    pub strip: Option<Strip>,
    out_rate: u32,
    sinc: Sinc,
    stretch: Option<Stretch>,
    /// Скорость без сохранения высоты: (сейчас, цель, шаг за кадр).
    vari: (f64, f64, f64),
    base: f64,
    chunk: Vec<f32>,
    tmp: Vec<f32>,
    src_end: bool,
    /// Перемотали: первый кусок подрезать до этой секунды.
    trim_to: Option<f64>,
}

impl Deck {
    pub fn new(src: TrackSource, key: String, gain: f32, out_rate: u32) -> Self {
        let step = src.rate as f64 / out_rate as f64;
        Deck {
            src,
            key,
            gain,
            strip: None,
            out_rate,
            sinc: Sinc::new(step),
            stretch: None,
            vari: (1.0, 1.0, 0.0),
            base: 0.0,
            chunk: vec![],
            tmp: vec![0.0; 2048],
            src_end: false,
            trim_to: None,
        }
    }
    /// Скорость на время сведения. key_lock — меняем темп, а высота остаётся.
    pub fn set_rate(&mut self, rate: f64, key_lock: bool) {
        if (rate - 1.0).abs() < 0.0005 {
            return;
        }
        if key_lock {
            self.stretch = Some(Stretch::new(self.out_rate, rate));
        } else {
            self.vari = (rate, rate, 0.0);
            self.sinc.set_step(self.natural() * rate);
        }
    }
    fn natural(&self) -> f64 {
        self.src.rate as f64 / self.out_rate as f64
    }
    pub fn rate(&self) -> f64 {
        self.stretch.as_ref().map(|s| s.rate()).unwrap_or(1.0) * self.vari.0
    }
    /// Плавно вернуться к записанной скорости.
    pub fn glide_home(&mut self, secs: f64) {
        let frames = (secs * self.out_rate as f64) as usize;
        if let Some(s) = &mut self.stretch {
            s.glide_to(1.0, frames);
        }
        self.vari.1 = 1.0;
        self.vari.2 = (1.0 - self.vari.0) / frames.max(1) as f64;
    }
    /// Секунда трека, которая прозвучит следующей.
    pub fn time(&self) -> f64 {
        self.base
            + match &self.stretch {
                Some(s) => s.time() / self.out_rate as f64,
                None => self.sinc.consumed() / self.src.rate as f64,
            }
    }
    pub fn seek(&mut self, secs: f64) {
        self.src.seek(secs);
        self.src_end = false;
        self.reset_chain(secs);
        self.trim_to = Some(secs);
    }
    fn reset_chain(&mut self, at: f64) {
        self.sinc.reset();
        if let Some(s) = &mut self.stretch {
            s.reset();
        }
        self.base = at;
    }
    /// Сменилось устройство, а с ним и частота вывода.
    pub fn set_out_rate(&mut self, rate: u32) {
        if rate == self.out_rate {
            return;
        }
        let at = self.time();
        self.out_rate = rate;
        self.sinc.set_step(self.natural() * self.vari.0);
        if let Some(s) = self.stretch.take() {
            if s.rate() != 1.0 {
                self.stretch = Some(Stretch::new(rate, s.rate()));
            }
        }
        self.seek(at);
    }

    fn fill_sinc(&mut self) -> Result<Flow, String> {
        if self.src_end {
            return Ok(Flow::End);
        }
        self.chunk.clear();
        let flow = self.src.read(&mut self.chunk)?;
        if flow == Flow::End {
            self.src_end = true;
            self.sinc.finish();
            return Ok(Flow::More); // хвост ещё лежит в окне пересчёта
        }
        if flow == Flow::More {
            let jumped = self.src.jumped_to.take();
            if let Some(to) = self.trim_to.take() {
                let real = jumped.unwrap_or(to);
                let cut = ((to - real) * self.src.rate as f64).max(0.0) as usize * 2;
                if cut >= self.chunk.len() {
                    self.src.jumped_to = Some(real + self.chunk.len() as f64 / 2.0 / self.src.rate as f64);
                    self.trim_to = Some(to);
                    return Ok(Flow::More);
                }
                self.chunk.drain(..cut);
                self.base = to.max(real);
            }
            self.sinc.push(&self.chunk);
        }
        Ok(flow)
    }

    /// Готовит out целиком или сколько получится. End — трек доиграл.
    pub fn render(&mut self, out: &mut [f32]) -> Result<(usize, Flow), String> {
        let want = out.len() / 2;
        let mut done = 0;
        while done < want {
            let n = match &mut self.stretch {
                None => {
                    let lim = if self.vari.2 != 0.0 { (want - done).min(256) } else { want - done };
                    self.sinc.pull(&mut out[done * 2..(done + lim) * 2])
                }
                Some(s) => {
                    let n = s.pull(&mut out[done * 2..]);
                    if n == 0 {
                        let got = self.sinc.pull(&mut self.tmp);
                        s.push(&self.tmp[..got * 2]);
                        if got > 0 {
                            continue;
                        }
                        if self.src_end {
                            s.finish();
                            let n = s.pull(&mut out[done * 2..]);
                            if n == 0 {
                                return Ok((done, Flow::End));
                            }
                            done += n;
                            continue;
                        }
                    }
                    n
                }
            };
            // Advance the rate glide only for frames actually rendered, not
            // source refills or fixed 256-frame estimates of partial blocks.
            if n>0&&self.vari.2!=0.0{
                self.vari.0+=self.vari.2*n as f64;
                if (self.vari.2>0.0)==(self.vari.0>=self.vari.1){self.vari=(self.vari.1,self.vari.1,0.0);}
                self.sinc.set_step(self.natural()*self.vari.0);
            }
            done += n;
            if done < want && n == 0 {
                match self.fill_sinc()? {
                    Flow::More => {}
                    f => return Ok((done, f)),
                }
            }
        }
        Ok((done, Flow::More))
    }
}
