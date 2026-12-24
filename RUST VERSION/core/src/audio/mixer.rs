//! Микшер на две деки: обычный кроссфейд, переход без паузы и DJ-сведение в разных стилях.
use super::deck::Deck;
use super::filters::{Ctl, Strip};
use super::fx::Echo;
use super::Flow;
use crate::dj::planner::{Style, Transition};
use std::f64::consts::FRAC_PI_2;

const CTL: usize = 32;

pub struct Mixer {
    pub cur: Deck,
    next: Option<Deck>,
    plan: Option<Transition>,
    echo: Option<Echo>,
    tail: Option<Echo>,
    out_rate: u32,
    pub progress: f64,
    /// Громкость, с которой новый трек остался после раннего конца старого, — доводим до 1.
    ramp: f32,
    temp: Vec<f32>,
}

/// Итог куска: сколько кадров, как идут дела, сменился ли трек (id нового).
pub struct Mixed {
    pub frames: usize,
    pub flow: Flow,
    pub advanced: Option<String>,
}

fn ramp(p: f64, a: f64, b: f64) -> f64 {
    ((p - a) / (b - a)).clamp(0.0, 1.0)
}
fn up(p: f64, a: f64, b: f64) -> f32 {
    (ramp(p, a, b) * FRAC_PI_2).sin() as f32
}
fn down(p: f64, a: f64, b: f64) -> f32 {
    (ramp(p, a, b) * FRAC_PI_2).cos() as f32
}
fn sweep(p: f64, from: f64, to: f64) -> f32 {
    (from * (to / from).powf(p)) as f32
}

/// Что делают уходящий и новый треки в точке перехода p (0..1). beat — доля одного удара от всей длины.
pub fn curves(style: Style, p: f64, beat: f64) -> (Ctl, Ctl) {
    let half = (beat / 2.0).clamp(0.01, 0.1);
    let (a, b) = (0.5 - half, 0.5 + half);
    match style {
        Style::Fade => (Ctl::all(down(p, 0.0, 1.0)), Ctl::all(up(p, 0.0, 1.0))),
        // верх и середина нового нарастают, на середине за один удар басы меняются местами
        Style::Blend => (
            Ctl { lo: down(p, a, b), mid: down(p, 0.5, 0.94), hi: down(p, 0.58, 1.0), ..Ctl::FULL },
            Ctl { lo: up(p, a, b), mid: up(p, 0.06, 0.5), hi: up(p, 0.0, 0.42), ..Ctl::FULL },
        ),
        // старый уезжает вверх под срез, новый раскрывается снизу
        Style::Filter => {
            let g = down(p, 0.6, 1.0);
            let i = up(p, 0.0, 0.3);
            (
                Ctl { lo: g * down(p, a, b), mid: g, hi: g, hp: sweep(ramp(p, 0.2, 1.0), 20.0, 2200.0), ..Ctl::FULL },
                Ctl { lo: i * up(p, a, b), mid: i, hi: i, lp: if p < 0.62 { sweep(ramp(p, 0.0, 0.62), 380.0, 20000.0) } else { 0.0 }, ..Ctl::FULL },
            )
        }
        // последний удар старого уходит в эхо, сам он обрывается, новый вступает с сильной доли
        Style::Echo => {
            let dry = down(p, 0.47, 0.5);
            (Ctl { send: if p < 0.5 { 0.9 } else { 0.0 }, ..Ctl::all(dry) }, Ctl::all(up(p, 0.0, 0.02)))
        }
        Style::Cut => (Ctl::all(down(p, 0.0, 1.0)), Ctl::all(up(p, 0.0, 0.5))),
    }
}

impl Mixer {
    pub fn new(cur: Deck, out_rate: u32) -> Self {
        Mixer { cur, next: None, plan: None, echo: None, tail: None, out_rate, progress: -1.0, ramp: 1.0, temp: vec![] }
    }
    pub fn has_next(&self) -> bool {
        self.next.is_some()
    }
    pub fn next_key(&self) -> Option<&str> {
        self.next.as_ref().map(|d| d.key.as_str())
    }
    pub fn set_next(&mut self, mut d: Deck, plan: Transition) {
        self.cancel_next();
        d.set_rate(plan.rate, plan.key_lock);
        if plan.next_start > 0.01 {
            d.seek(plan.next_start);
        }
        if plan.style.filters() {
            let (o, i) = curves(plan.style, 0.0, plan.beat_share());
            d.strip = Some(Strip::new(self.out_rate, false, i));
            self.cur.strip = Some(Strip::new(self.out_rate, true, o));
        }
        if plan.style == Style::Echo {
            self.echo = Some(Echo::new(self.out_rate, plan.beat * 0.75));
        }
        self.next = Some(d);
        self.plan = Some(plan);
    }
    pub fn cancel_next(&mut self) {
        if self.next.take().is_some() {
            if let Some(s) = &mut self.cur.strip {
                s.retire();
            }
        }
        self.plan = None;
        self.echo = None;
        self.progress = -1.0;
    }
    pub fn seek(&mut self, t: f64) {
        self.cancel_next();
        self.tail = None;
        self.ramp = 1.0;
        self.cur.seek(t);
    }
    pub fn set_out_rate(&mut self, rate: u32) {
        if rate != self.out_rate {
            self.cancel_next();
            self.tail = None;
            self.cur.strip = None;
            self.out_rate = rate;
            self.cur.set_out_rate(rate);
        }
    }

    pub fn render(&mut self, out: &mut [f32]) -> Result<Mixed, String> {
        let want = out.len() / 2;
        let t0 = self.cur.time();
        let (got, flow) = self.cur.render(out)?;
        let t1 = self.cur.time();
        let mut res = Mixed { frames: got, flow, advanced: None };
        let mixing = self.plan.as_ref().is_some_and(|p| p.length > 0.0 && got > 0 && t1 >= p.mix_out);
        if !mixing {
            Self::solo(&mut self.cur, &mut out[..got * 2], &mut self.ramp);
        } else {
            let plan = self.plan.clone().expect("проверено выше");
            let dt = (t1 - t0) / got as f64;
            let f0 = if t0 < plan.mix_out && dt > 0.0 { (((plan.mix_out - t0) / dt).ceil() as usize).min(got) } else { 0 };
            Self::solo(&mut self.cur, &mut out[..f0 * 2], &mut self.ramp);
            self.overlap(&mut out[f0 * 2..got * 2], &plan, t0 + f0 as f64 * dt, dt)?;
            self.progress = ((t1 - plan.mix_out) / plan.length).clamp(0.0, 1.0);
            if plan.cut && t1 >= plan.mix_out + plan.length {
                res.advanced = Some(self.advance());
                res.flow = Flow::More;
            }
        }
        // текущий кончился — следующий продолжает в этом же куске
        if res.flow == Flow::End && self.next.is_some() && res.advanced.is_none() {
            res.advanced = Some(self.advance());
            let (more, flow) = self.cur.render(&mut out[got * 2..want * 2])?;
            Self::solo(&mut self.cur, &mut out[got * 2..(got + more) * 2], &mut self.ramp);
            res.frames = got + more;
            res.flow = flow;
        }
        if let Some(e) = &mut self.tail {
            for f in out[..res.frames * 2].chunks_exact_mut(2) {
                let y = e.run([0.0; 2], 0.0);
                f[0] += y[0];
                f[1] += y[1];
            }
            e.left = e.left.saturating_sub(res.frames);
            if e.left == 0 {
                self.tail = None;
            }
        }
        Ok(res)
    }

    fn solo(d: &mut Deck, buf: &mut [f32], ramp: &mut f32) {
        if let Some(s) = &mut d.strip {
            buf.chunks_mut(CTL * 2).for_each(|c| s.run(c, Ctl::FULL));
            if s.retired() {
                d.strip = None;
            }
        }
        if d.gain != 1.0 || *ramp < 1.0 {
            for f in buf.chunks_exact_mut(2) {
                *ramp = (*ramp + 0.0005).min(1.0);
                f[0] *= d.gain * *ramp;
                f[1] *= d.gain * *ramp;
            }
        }
    }

    fn overlap(&mut self, buf: &mut [f32], plan: &Transition, t0: f64, dt: f64) -> Result<(), String> {
        let n = buf.len() / 2;
        let next = self.next.as_mut().expect("есть план — есть и дека");
        self.temp.clear();
        self.temp.resize(n * 2, 0.0);
        // у «эха» новый трек вступает не сразу, а через удар
        let wait = if plan.in_delay > 0.0 && dt > 0.0 { (((plan.mix_out + plan.in_delay - t0) / dt).ceil().max(0.0) as usize).min(n) } else { 0 };
        if wait < n {
            next.render(&mut self.temp[wait * 2..])?;
        }
        let beat = plan.beat_share();
        for (k, (o, i)) in buf.chunks_mut(CTL * 2).zip(self.temp.chunks_mut(CTL * 2)).enumerate() {
            let t = t0 + ((k * CTL + o.len() / 2) as f64) * dt;
            let p = ((t - plan.mix_out) / plan.length).clamp(0.0, 1.0);
            let (mut co, ci) = curves(plan.style, p, beat);
            let ci = if plan.in_delay > 0.0 { Ctl::all(1.0) } else { ci };
            if let Some(e) = &mut self.echo {
                let g = self.cur.gain;
                let wet: Vec<[f32; 2]> = o.chunks_exact(2).map(|f| e.run([f[0] * g, f[1] * g], co.send)).collect();
                co.send = 0.0;
                gain(o, self.cur.gain * co.mid);
                for (f, w) in o.chunks_exact_mut(2).zip(wet) {
                    f[0] += w[0];
                    f[1] += w[1];
                }
            } else if let Some(s) = &mut self.cur.strip {
                s.run(o, co);
                gain(o, self.cur.gain);
            } else {
                gain(o, self.cur.gain * co.mid);
            }
            match &mut next.strip {
                Some(s) => {
                    s.run(i, ci);
                    gain(i, next.gain);
                }
                None => gain(i, next.gain * ci.mid),
            }
            self.ramp = ci.mid;
            o.iter_mut().zip(i.iter()).for_each(|(a, b)| *a += b);
        }
        Ok(())
    }

    fn advance(&mut self) -> String {
        let mut d = self.next.take().expect("есть что ставить");
        if let Some(s) = &mut d.strip {
            s.retire();
        }
        let plan = self.plan.take();
        // без паузы и без кроссфейда новый трек сразу звучит в полную громкость
        if self.progress < 0.0 || plan.as_ref().is_some_and(|p| p.length <= 0.0) {
            self.ramp = 1.0;
        }
        // разогнанный под прошлый трек возвращаем к его темпу за 16 ударов
        d.glide_home(plan.map(|p| (p.beat * 16.0).clamp(4.0, 12.0)).unwrap_or(8.0));
        self.cur = d;
        self.tail = self.echo.take();
        self.progress = -1.0;
        self.cur.key.clone()
    }
}
fn gain(b: &mut [f32], g: f32) {
    if g != 1.0 {
        b.iter_mut().for_each(|x| *x *= g);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_style_starts_with_old_and_ends_with_new() {
        for s in [Style::Fade, Style::Blend, Style::Filter, Style::Cut] {
            let (o, i) = curves(s, 0.0, 1.0 / 32.0);
            assert!(o.lo > 0.99 && o.mid > 0.99 && i.mid < 0.01, "{s:?}");
            let (o, i) = curves(s, 1.0, 1.0 / 32.0);
            assert!(o.lo < 0.01 && o.mid < 0.01 && o.hi < 0.01 && i.lo > 0.99 && i.mid > 0.99 && i.hi > 0.99, "{s:?}");
        }
    }
    #[test]
    fn bass_never_doubles() {
        for s in [Style::Blend, Style::Filter] {
            for k in 0..=100 {
                let (o, i) = curves(s, k as f64 / 100.0, 1.0 / 32.0);
                assert!(o.lo * o.lo + i.lo * i.lo < 1.02, "{s:?} {k}");
            }
        }
    }
}
