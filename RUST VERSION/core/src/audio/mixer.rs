//! Микшер на две деки: обычный кроссфейд, переход без паузы и DJ-сведение в разных стилях.
use super::deck::Deck;
use super::filters::{Ctl, Strip};
use super::fx::Echo;
use super::Flow;
use crate::dj::planner::{Style, Transition};
use crate::dj::stems::StemSources;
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
    outgoing_stems:Option<StemLayer>,
    incoming_stems:Option<StemLayer>,
}

// Two synchronized, already verified local decks. Only used while both
// masters are being mixed. The master remains authoritative, so a failed stem
// decoder or mismatched block never interrupts ordinary playback.
struct StemLayer{
    instrumental:Deck,vocals:Deck,
    ib:Vec<f32>,vb:Vec<f32>,started:bool,last_delta:[f32;2],out_rate:u32
}
impl StemLayer{
    fn new(s:StemSources,out_rate:u32,rate:f64)->Self{
        let mut instrumental=Deck::new(s.instrumental,"instrumental".into(),1.0,out_rate);
        let mut vocals=Deck::new(s.vocals,"vocals".into(),1.0,out_rate);
        instrumental.set_rate(rate,false);vocals.set_rate(rate,false);
        Self{instrumental,vocals,ib:vec![],vb:vec![],started:false,last_delta:[0.0;2],out_rate}
    }
    fn fallback(&mut self,master:&mut [f32])->bool{
        // If a valid layer fails mid-mix, release the last applied offset over
        // a few ms rather than exposing a hard one-sample discontinuity.
        let n=(master.len()/2).min((self.out_rate/100).max(1) as usize);
        for (j,f) in master.chunks_exact_mut(2).take(n).enumerate(){
            let w=1.0-(j+1) as f32/n as f32;
            for c in 0..2{f[c]+=self.last_delta[c]*w;}
        }
        self.last_delta=[0.0;2];false
    }
    fn apply(&mut self,master:&mut [f32],source_time:f64,p0:f64,dp:f64,incoming:bool)->bool{
        let n=master.len()/2;if n==0{return true;}
        if !self.started{
            if source_time>0.00001{self.instrumental.seek(source_time);self.vocals.seek(source_time);}
            self.started=true;
        }
        // Identical non-stretched resampler clocks are required. If the
        // source clock has drifted just a few milliseconds, use the master.
        if (self.instrumental.time()-source_time).abs()>0.003||(self.vocals.time()-source_time).abs()>0.003{return self.fallback(master);}
        self.ib.resize(master.len(),0.0);self.vb.resize(master.len(),0.0);
        let ok=|r:Result<(usize,Flow),String>|r.is_ok_and(|(got,flow)|got==n&&flow!=Flow::Starved);
        if !ok(self.instrumental.render(&mut self.ib))||!ok(self.vocals.render(&mut self.vb)){return self.fallback(master);}
        let (mut reference,mut residual)=(0.0f64,0.0f64);let mut valid=true;
        for ((m,i),v) in master.iter().zip(&self.ib).zip(&self.vb){
            let (m,i,v)=(*m as f64,*i as f64,*v as f64);
            if !m.is_finite()||!i.is_finite()||!v.is_finite(){valid=false;break;}
            reference+=m*m;residual+=(m-i-v).powi(2);
        }
        // A quiet block may contain only quantization noise; relative and
        // absolute tolerance protect it without accepting another recording.
        if !valid||residual/(reference.max(n as f64*1e-7))>0.04{return self.fallback(master);}
        for (j,frame) in master.chunks_exact_mut(2).enumerate(){
            let p=(p0+dp*j as f64).clamp(0.0,1.0);
            let amount=if incoming{down(p,0.40,0.78)}else{up(p,0.08,0.42)};
            // Remove the supplied, verified vocal signal, not EQ-estimated
            // frequencies. This leaves the actual instrumental signal plus
            // the master's small residual.
            for c in 0..2{let delta=-self.vb[j*2+c]*amount;frame[c]+=delta;self.last_delta[c]=delta;}
        }
        true
    }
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
            Ctl { lo: down(p, a, b), mid: down(p, 0.18, 0.82), hi: down(p, 0.12, 0.72), ..Ctl::FULL },
            Ctl { lo: up(p, a, b), mid: up(p, 0.18, 0.82), hi: up(p, 0.12, 0.72), ..Ctl::FULL },
        ),
        // старый уезжает вверх под срез, новый раскрывается снизу
        Style::Filter => {
            let g = down(p, 0.18, 0.82);
            let i = up(p, 0.18, 0.82);
            (
                Ctl { lo: down(p, a, b), mid: g, hi: g, hp: sweep(ramp(p, 0.2, 1.0), 20.0, 2200.0), ..Ctl::FULL },
                Ctl { lo: up(p, a, b), mid: i, hi: i, lp: if p < 0.62 { sweep(ramp(p, 0.0, 0.62), 380.0, 20000.0) } else { 0.0 }, ..Ctl::FULL },
            )
        }
        // последний удар старого уходит в эхо, сам он обрывается, новый вступает с сильной доли
        Style::Echo => {
            let dry = down(p, 0.44, 0.5);
            (Ctl { send: 0.42*up(p,0.0,0.08)*down(p,0.44,0.5), ..Ctl::all(dry) }, Ctl::all(up(p, 0.5, 0.52)))
        }
        Style::Cut => (Ctl::all(down(p, 0.0, 0.5)), Ctl::all(up(p, 0.5, 1.0))),
    }
}

impl Mixer {
    pub fn new(cur: Deck, out_rate: u32) -> Self {
        Mixer { cur, next: None, plan: None, echo: None, tail: None, out_rate, progress: -1.0, ramp: 1.0, temp: vec![], outgoing_stems:None,incoming_stems:None }
    }
    pub fn has_next(&self) -> bool {
        self.next.is_some()
    }
    pub fn next_key(&self) -> Option<&str> {
        self.next.as_ref().map(|d| d.key.as_str())
    }
    pub fn stems_active(&self)->bool{self.outgoing_stems.is_some()||self.incoming_stems.is_some()}
    pub fn set_next(&mut self, mut d: Deck, plan: Transition, outgoing:Option<StemSources>,incoming:Option<StemSources>) {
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
            self.echo = Some(Echo::new(self.out_rate, plan.beat * 0.5));
        }
        // Independent WSOLA grains are not phase-identical, so real stem
        // layers are permitted only on native or shared resampling clocks.
        let safe=plan.auto.is_some()&&plan.matched&&plan.in_delay==0.0&&(!plan.key_lock||(plan.rate-1.0).abs()<0.0005);
        if safe{
            self.outgoing_stems=outgoing.map(|s|StemLayer::new(s,self.out_rate,1.0));
            self.incoming_stems=incoming.map(|s|StemLayer::new(s,self.out_rate,plan.rate));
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
        self.outgoing_stems=None;self.incoming_stems=None;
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
        let next_at=next.time();
        if wait < n {
            next.render(&mut self.temp[wait * 2..])?;
        }
        if wait==0&&plan.length>0.0{
            let p0=(t0-plan.mix_out)/plan.length;let dp=dt/plan.length;
            if self.outgoing_stems.as_mut().is_some_and(|s|!s.apply(buf,t0,p0,dp,false)){self.outgoing_stems=None;}
            if self.incoming_stems.as_mut().is_some_and(|s|!s.apply(&mut self.temp,next_at,p0,dp,true)){self.incoming_stems=None;}
        }
        let beat = plan.beat_share();
        for (k, (o, i)) in buf.chunks_mut(CTL * 2).zip(self.temp.chunks_mut(CTL * 2)).enumerate() {
            let t = t0 + ((k * CTL + o.len() / 2) as f64) * dt;
            let p = ((t - plan.mix_out) / plan.length).clamp(0.0, 1.0);
            let (co, ci) = curves(plan.style, p, beat);
            let ci = if plan.in_delay > 0.0 { Ctl::FULL } else { ci };
            if let Some(e) = &mut self.echo {
                let g = self.cur.gain;
                for f in o.chunks_exact_mut(2){
                    let w=e.run([f[0]*g,f[1]*g],co.send);
                    f[0]=f[0]*g*co.mid+w[0];f[1]=f[1]*g*co.mid+w[1];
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
            if plan.in_delay>0.0{
                // Render starts exactly at the aligned downbeat; ramp over the
                // first ~12 ms instead of exposing a full-amplitude sample jump.
                let attack=0.012_f64.min(plan.length*0.4);
                for (j,f) in i.chunks_exact_mut(2).enumerate(){
                    let at=t0+(k*CTL+j) as f64*dt;
                    let g=up(at,plan.mix_out+plan.in_delay,plan.mix_out+plan.in_delay+attack);
                    f[0]*=g;f[1]*=g;self.ramp=g;
                }
            }else{self.ramp=ci.mid;}
            o.iter_mut().zip(i.iter()).for_each(|(a, b)| *a += b);
        }
        Ok(())
    }

    fn advance(&mut self) -> String {
        self.outgoing_stems=None;self.incoming_stems=None;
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
    #[test]
    fn complementary_band_power_and_echo_onset(){
        let mut peak=0.0f32;
        for style in [Style::Blend,Style::Filter]{
            for k in 0..=1000{
                let (o,i)=curves(style,k as f64/1000.0,1.0/32.0);
                for (a,b) in [(o.lo,i.lo),(o.mid,i.mid),(o.hi,i.hi)]{peak=peak.max(a*a+b*b);assert!(a*a+b*b<=1.001);}
            }
        }
        let (o,i)=curves(Style::Echo,0.5,1.0/2.0);
        assert!(o.mid<0.001&&i.mid<0.001&&o.send<0.001);
        println!("max summed band power={peak:.3} (old blend midpoint 2.0)");
    }
    #[test]
    fn actual_decoder_mixer_aligns_synthetic_pulses(){
        use crate::audio::source::TrackSource;
        use std::{fs,io::Write,path::Path};
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {fn drop(&mut self){for name in ["a.wav","b.wav"]{let _=fs::remove_file(self.0.join(name));}let _=fs::remove_dir(&self.0);}}
        fn fixture(p:&Path,bpm:f64,phase:f64,ch:usize){
            let mut f=fs::File::create_new(p).unwrap();let frames=48000*16u32;let bytes=frames*4;
            f.write_all(b"RIFF").unwrap();f.write_all(&(36+bytes).to_le_bytes()).unwrap();f.write_all(b"WAVEfmt ").unwrap();
            f.write_all(&16u32.to_le_bytes()).unwrap();f.write_all(&1u16.to_le_bytes()).unwrap();f.write_all(&2u16.to_le_bytes()).unwrap();
            f.write_all(&48000u32.to_le_bytes()).unwrap();f.write_all(&192000u32.to_le_bytes()).unwrap();f.write_all(&4u16.to_le_bytes()).unwrap();f.write_all(&16u16.to_le_bytes()).unwrap();
            f.write_all(b"data").unwrap();f.write_all(&bytes.to_le_bytes()).unwrap();
            let beat=60.0/bpm;let mut data=Vec::with_capacity(bytes as usize);
            for k in 0..frames{
                let t=k as f64/48000.0;let u=(t-phase).rem_euclid(beat);
                let x=if t>=phase&&u<0.020{((std::f64::consts::PI*u/0.020).sin().powi(2)*19000.0) as i16}else{0};
                for i in 0..2{data.extend_from_slice(&(if i==ch{x}else{0i16}).to_le_bytes());}
            }
            f.write_all(&data).unwrap();
        }
        let dir=Cleanup(std::env::temp_dir().join(format!("undertone-dj-pulse-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())));
        fs::create_dir(&dir.0).unwrap();
        fixture(&dir.0.join("a.wav"),120.0,0.25,0);
        fixture(&dir.0.join("b.wav"),127.2,0.37,1);
        // Verify glide rate is driven by actual output frames even with tiny
        // varying render blocks and source refill boundaries.
        let mut glide=Deck::new(TrackSource::file(&dir.0.join("a.wav"),16.0).unwrap(),"glide".into(),1.0,48000);
        glide.set_rate(0.94,false);glide.glide_home(1.0);
        let mut count=0usize;
        while count<48000{
            let n=(48000-count).min(if count%2==0{127}else{81});
            let mut b=vec![0.0;n*2];let (got,_)=glide.render(&mut b).unwrap();assert_eq!(got,n);count+=got;
            let expected=0.94+0.06*count as f64/48000.0;
            assert!((glide.rate()-expected).abs()<0.00001,"{} vs {expected}",glide.rate());
        }
        for key_lock in [false,true]{
            let a=Deck::new(TrackSource::file(&dir.0.join("a.wav"),16.0).unwrap(),"a".into(),1.0,48000);
            let b=Deck::new(TrackSource::file(&dir.0.join("b.wav"),16.0).unwrap(),"b".into(),1.0,48000);
            let mut mix=Mixer::new(a,48000);
            let plan=Transition{mix_out:4.25,length:8.0,next_start:0.37,rate:120.0/127.2,key_lock,style:Style::Fade,cut:true,beat:0.5,in_delay:0.0,matched:true,bars:4,auto:None};
            mix.set_next(b,plan,None,None);
            let mut out=Vec::new();let mut buf=vec![0.0f32;2048];
            while out.len()/2<48000*13{
                let r=mix.render(&mut buf).unwrap();assert!(r.frames>0);out.extend_from_slice(&buf[..r.frames*2]);
            }
            let mut errors=Vec::new();
            for beat in 2..=13{
                let at=((4.25+beat as f64*0.5)*48000.0) as usize;
                let peak=|ch:usize|(at-1440..at+2400).max_by(|a,b|out[a*2+ch].abs().total_cmp(&out[b*2+ch].abs())).unwrap();
                let (l,r)=(peak(0),peak(1));assert!(out[l*2].abs()>0.03&&out[r*2+1].abs()>0.03,"missing pulse {beat}");
                errors.push(l.abs_diff(r) as f64/48.0);
            }
            let worst=errors.iter().copied().fold(0.0,f64::max);
            println!("native decode + mixer key_lock={key_lock}, max pulse disagreement={worst:.2}ms");
            assert!(worst<25.0,"{errors:?}");
            assert!(out.iter().all(|v|v.is_finite()&&v.abs()<=1.0));
        }
    }
    #[test]
    fn real_local_stem_mix_removes_supplied_vocals_then_restores(){
        use crate::dj::{stems::{tests::fixture,StemBinding},planner::AutoInfo};
        use crate::audio::source::TrackSource;
        let f=fixture();let master=f.0.join("master.wav");
        let binding=StemBinding::validate(&master,&f.0.join("instrumental.wav"),&f.0.join("vocals.wav")).unwrap();
        let a=Deck::new(TrackSource::file(&f.0.join("quiet.wav"),10.0).unwrap(),"out".into(),1.0,48000);
        let b=Deck::new(TrackSource::file(&master,10.0).unwrap(),"in".into(),1.0,48000);
        let mut mix=Mixer::new(a,48000);
        let p=Transition{mix_out:1.0,length:4.0,next_start:0.0,rate:1.0,key_lock:true,style:Style::Fade,cut:true,beat:0.5,in_delay:0.0,matched:true,bars:2,auto:Some(AutoInfo{energy:"flat",target_energy:Some(0.5),reason:"fixture",source:"stems",requested_bars:2,queue_preserved:true})};
        mix.set_next(b,p,None,Some(binding.open_for(&master).unwrap()));
        assert!(mix.stems_active());
        let mut out=Vec::new();let mut b=vec![0.0;2048];
        while out.len()/2<48000*5{
            let r=mix.render(&mut b).unwrap();assert!(r.frames>0);out.extend_from_slice(&b[..r.frames*2]);
        }
        let rms=|start:f64,end:f64,ch:usize|{
            let (a,b)=((start*48000.0) as usize,(end*48000.0) as usize);
            ((a..b).map(|k|out[k*2+ch].powi(2) as f64).sum::<f64>()/(b-a) as f64).sqrt()
        };
        let early=(rms(2.0,2.4,0),rms(2.0,2.4,1));let late=(rms(4.5,4.8,0),rms(4.5,4.8,1));
        println!("real stem RMS early L/R={early:?}, late L/R={late:?}");
        assert!(early.0>0.03&&early.1<0.0005);
        assert!(late.0>0.05&&late.1>0.05);
        assert!(out.iter().all(|v|v.is_finite()&&v.abs()<=1.0));
    }
}
