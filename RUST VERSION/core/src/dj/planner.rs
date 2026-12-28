//! Как свести два трека: где начать, откуда вступить, с какой скоростью и в каком стиле.
use super::analysis::{key_distance, Analysis};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    /// Обычный плавный переход (или без паузы при нулевой длине).
    Fade,
    /// Длинное сведение со сменой баса.
    Blend,
    /// Старый уходит под срез, новый раскрывается.
    Filter,
    /// Последний удар старого — в эхо, новый с сильной доли. Темпы могут быть любыми.
    Echo,
    /// Резкая смена на сильную долю.
    Cut,
}
impl Style {
    pub fn filters(self) -> bool {
        matches!(self, Style::Blend | Style::Filter)
    }
    pub fn title(self) -> &'static str {
        match self {
            Style::Fade => "плавно",
            Style::Blend => "смена баса",
            Style::Filter => "фильтр",
            Style::Echo => "эхо",
            Style::Cut => "резко",
        }
    }
}

/// Времена — в секундах внутри файлов; длина — по часам уходящего трека.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Transition {
    pub mix_out: f64,
    pub length: f64,
    pub next_start: f64,
    pub rate: f64,
    pub key_lock: bool,
    pub style: Style,
    /// К концу перехода старый трек обрывается, а не доигрывает хвост.
    pub cut: bool,
    /// Удар уходящего трека, секунд.
    pub beat: f64,
    /// Новый вступает через столько секунд после начала перехода.
    pub in_delay: f64,
    pub matched: bool,
    pub bars: u32,
    pub auto: Option<AutoInfo>,
}
impl Transition {
    /// Переход из настроек воспроизведения: кроссфейд или просто без паузы.
    pub fn plain(duration: f64, fade: f64) -> Self {
        Transition {
            mix_out: (duration - fade).max(0.0),
            length: fade,
            next_start: 0.0,
            rate: 1.0,
            key_lock: false,
            style: Style::Fade,
            cut: false,
            beat: 0.5,
            in_delay: 0.0,
            matched: false,
            bars: 0,
            auto: None,
        }
    }
    /// Какую часть перехода занимает один удар.
    pub fn beat_share(&self) -> f64 {
        if self.length > 0.0 { self.beat / self.length } else { 0.1 }
    }
    pub fn end(&self) -> f64 {
        self.mix_out + self.length
    }
}

#[derive(Clone,Debug,PartialEq,Serialize)]
#[serde(rename_all="camelCase")]
pub struct AutoInfo {
    pub energy: &'static str,
    pub target_energy: Option<f64>,
    pub reason: &'static str,
    pub source: &'static str,
    pub requested_bars: u32,
    pub queue_preserved: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub bars: u32,
    pub match_tempo: bool,
    pub key_lock: bool,
    /// None — подобрать самому.
    pub style: Option<Style>,
}

/// Сильнее не разгоняем: слышно, что песня «поплыла». С сохранением высоты запас чуть больше.
fn max_stretch(key_lock: bool) -> f64 {
    if key_lock { 0.10 } else { 0.07 }
}

/// Во сколько раз ускорить новый трек, чтобы удары совпали. Темп мог определиться вдвое — пробуем и так.
pub fn match_rate(cur: f64, next: f64, key_lock: bool) -> Option<f64> {
    if !cur.is_finite()||!next.is_finite()||cur <= 0.0 || next <= 0.0 {
        return None;
    }
    let best = [0.5, 1.0, 2.0].map(|m| cur / (next * m)).into_iter().min_by(|a, b| a.ln().abs().total_cmp(&b.ln().abs()))?;
    ((best - 1.0).abs() <= max_stretch(key_lock)).then_some(best)
}

/// План перехода. pos — где сейчас текущий трек: раньше начать нельзя. now — «свести сейчас».
pub fn plan(cur: Option<&Analysis>, duration: f64, next: Option<&Analysis>, o: Options, pos: f64, now: bool) -> Transition {
    let duration = cur.map(|c| c.duration).filter(|d| *d > 0.0).map(|d| d.min(duration)).unwrap_or(duration);
    let earliest = if now { pos + 1.2 } else { (pos + 1.5).max(duration * 0.35) };
    let (Some(c), Some(n)) = (cur.filter(|c| c.reliable_beat()), next.filter(|n| n.reliable_beat())) else {
        return plain(cur, duration, next, earliest, now);
    };
    let rate = if o.match_tempo { match_rate(c.bpm, n.bpm, o.key_lock) } else { None };
    let style = match (rate, o.style) {
        (_, Some(Style::Cut)) => Style::Cut,
        (_, Some(Style::Echo)) => Style::Echo,
        // темпы не сошлись: два бита сразу — каша, поэтому уходим в эхо
        (None, _) => Style::Echo,
        (_, Some(Style::Fade)) => Style::Fade,
        (_, Some(s)) => s,
        // тональности спорят — фильтр прячет гармонию, пока звучат оба
        _ if key_distance(c, n) > 2.0 => Style::Filter,
        _ => Style::Blend,
    };
    if !c.reliable_bar() || !n.reliable_bar(){
        return plain(cur,duration,next,earliest,now);
    }
    if matches!(style, Style::Echo | Style::Cut) {
        return drop_in(c, duration, n, o, earliest, now, style);
    }
    let rate = rate.unwrap_or(1.0);
    let bar = c.bar();
    let clash = style == Style::Filter && o.style.is_none();
    let octave=(c.bpm/(n.bpm*rate)-1.0).abs()>0.05;
    // Half/double beat grids align at shared boundaries only. Avoid extended
    // rhythmic or harmonic overlap and keep the swap midpoint on both grids.
    let mut bars = if octave||clash{o.bars.min(4)}else{o.bars.min(16)};
    bars=bars.max(2);
    if octave&&bars%2!=0{bars-=1;}
    while bars>2 && (bars as f64*bar*rate+0.5)>n.duration.min(n.last_loud.max(0.0)){bars/=2;}

    if now {
        bars = bars.min(8);
    }
    // середина перехода (смена баса) — там, где у старого начинается концовка
    let limit = duration - 0.25;
    let anchor = |len: f64| {
        let mid = if c.outro_start > duration * 0.5 { c.outro_start } else { c.last_loud - len * 0.25 };
        (mid - len / 2.0).min(limit - len)
    };
    while bars > 2 && !now && anchor(bars as f64 * bar) < earliest {
        bars /= 2;
    }
    while bars > 2 && earliest + bar + bars as f64 * bar > limit {
        bars /= 2;
    }
    let length = bars as f64 * bar;
    if octave{
        let incoming_bars=length*rate/(2.0*n.bar());
        if (incoming_bars-incoming_bars.round()).abs()>0.001{return drop_in(c,duration,n,o,earliest,now,Style::Echo);}
    }
    let mix_out = if now {
        // ближайшая граница четырёх тактов, если до неё недолго, иначе — ближайшая сильная доля
        let four = Analysis::next_line(c.phrase, bar * 4.0, earliest);
        if four - earliest < bar * 2.5 && four + length < limit { four } else { Analysis::next_line(c.downbeat, bar, earliest) }
    } else {
        let want = anchor(length);
        let four = Analysis::next_line(c.phrase, bar * 4.0, want - bar * 2.0);
        if four >= earliest && four + length <= limit { four } else { Analysis::prev_line(c.downbeat, bar, want).max(Analysis::next_line(c.downbeat, bar, earliest)) }
    };
    if mix_out + length > limit + 0.2 || mix_out<earliest-0.01 {
        return drop_in(c, duration, n, o, earliest, now, Style::Echo);
    }
    let Some(next_start)=entry(n,length*rate/2.0,length*rate+0.25)else{
        return drop_in(c,duration,n,o,earliest,now,Style::Echo);
    };
    Transition {
        mix_out,
        length,
        next_start,
        rate,
        key_lock: o.key_lock,
        style,
        cut: true,
        beat: c.beat(),
        in_delay: 0.0,
        matched: true,
        bars,
        auto: None,
    }
}

/// Autonomous policy for the adjacent tracks only. It never mutates the queue;
/// uncertainty is a reason for shorter, less intrusive transitions.
pub fn plan_auto(cur:Option<&Analysis>,duration:f64,next:Option<&Analysis>,pos:f64,now:bool)->Transition{
    let values=cur.zip(next).filter(|(c,n)|c.energy.is_finite()&&n.energy.is_finite()).map(|(c,n)|(c.energy.clamp(0.0,1.0),n.energy.clamp(0.0,1.0)));
    let (energy,target,delta)=if let Some((c,n))=values{
        let d=n-c;
        (if d>0.07{"up"}else if d< -0.07{"down"}else{"flat"},Some((c+0.65*d).clamp(0.0,1.0)),d.abs())
    }else{("unknown",None,0.0)};
    let pair=cur.zip(next);
    let secure=pair.is_some_and(|(c,n)|c.reliable_bar()&&n.reliable_bar());
    let rate=pair.filter(|_|secure).and_then(|(c,n)|match_rate(c.bpm,n.bpm,true)).filter(|r|(r-1.0).abs()<=0.075);
    let (bars,style,reason)=if !secure{
        (0,Style::Fade,"Неуверенная ритмическая сетка: плавный переход")
    }else if rate.is_none(){
        (1,Style::Echo,"Темпы сильно различаются: короткий эхо-переход")
    }else{
        let (c,n)=pair.unwrap();let r=rate.unwrap();
        let octave=(c.bpm/(n.bpm*r)-1.0).abs()>0.05;
        let key=key_distance(c,n);
        if octave||(r-1.0).abs()>0.05||key>2.0||delta>0.22{
            (4,Style::Filter,"Различаются ритм, тональность или энергия: короткий переход с фильтром")
        }else if n.intro_end-n.first_sound < n.bar()*3.5 || c.last_loud-c.outro_start < c.bar()*3.5 {
            (4,Style::Filter,"Недостаточно длинных вступления и финала: короткое сведение с фильтром")
        }else if energy=="up"||c.key<0||n.key<0||now{
            (4,Style::Blend,"Подъём энергии: короткое сведение в такт")
        }else{
            (8,Style::Blend,"Совместимые ритм, тональность и энергия: сведение по фразам")
        }
    };
    let earliest=if now{pos+1.2}else{(pos+1.5).max(duration*0.35)};
    let mut p=if !secure{plain(cur,duration,next,earliest,now)}else{
        plan(cur,duration,next,Options{bars:bars.max(2),match_tempo:rate.is_some(),key_lock:true,style:Some(style)},pos,now)
    };
    let reason=if p.style==Style::Fade&&style!=Style::Fade{"Не хватает безопасного участка для сведения: плавный переход"}else if p.style==Style::Echo&&style!=Style::Echo{"Нет подходящей общей границы фразы: короткий эхо-переход"}else{reason};
    p.auto=Some(AutoInfo{energy,target_energy:target,reason,source:"full",requested_bars:bars,queue_preserved:true});
    p
}

/// С какой секунды запускать новый: чтобы через lead секунд у него кончилось вступление и вошёл бас.
fn entry(n:&Analysis,lead:f64,needed:f64)->Option<f64>{
    let bar=n.bar();
    let first=Analysis::next_line(n.downbeat,bar,(n.first_sound-0.05).max(0.0));
    let limit=(n.duration-0.1).min(if n.last_loud>0.0{n.last_loud+0.1}else{n.duration})-needed;
    if first>limit||first<0.0||first>n.duration*0.45{return None;}
    if n.intro_end>0.0{
        let want=(n.intro_end-lead).clamp(first,limit);
        let nearest=Analysis::next_line(n.downbeat,bar,want-bar*0.5);
        if nearest>=first&&nearest<=limit&&nearest<=n.duration*0.45{return Some(nearest);}
    }
    Some(first)
}

/// Вход «в пол»: новый начинается с сильной доли, сразу с того места, где он уже качает.
fn drop_in(c: &Analysis, duration: f64, n: &Analysis, o: Options, earliest: f64, now: bool, style: Style) -> Transition {
    let (bar, beat) = (c.bar(), c.beat());
    let limit = duration - beat - 0.1;
    let want = if now { earliest + beat } else { c.outro_start.min(limit).max(earliest + beat) };
    let four = Analysis::next_line(c.phrase, bar * 4.0, want - if now { 0.0 } else { bar * 2.0 });
    let near = four >= earliest + beat && four <= limit && (!now || four - want < bar * 2.5);
    let drop = if near { four } else { Analysis::next_line(c.downbeat, bar, want) };
    let drop = if drop > limit { Analysis::prev_line(c.downbeat, bar, limit) } else { drop };
    if drop < earliest+beat-0.01 || drop+beat>duration || drop<=0.02{
        return plain(Some(c),duration,Some(n),earliest,now);
    }
    let Some(next_start)=entry(n,0.0,beat+0.2)else{return plain(Some(c),duration,Some(n),earliest,now);};
    let (mix_out,length,in_delay)=match style{
        Style::Cut=>(drop-0.02,0.04,0.02),
        _=>(drop-beat,beat*2.0,beat),
    };
    Transition { mix_out, length, next_start, rate: 1.0, key_lock: o.key_lock, style, cut: true, beat, in_delay, matched: false, bars: 1, auto: None }
}

/// Бита нет или анализ ещё не готов: плавный переход, но без тишины по краям.
fn plain(cur: Option<&Analysis>, duration: f64, next: Option<&Analysis>, earliest: f64, now: bool) -> Transition {
    let mut length: f64 = if now { 5.0 } else { 7.0 };
    let end = cur.filter(|c| c.last_loud > duration * 0.5).map(|c| (c.last_loud + length * 0.4).min(duration - 0.3)).unwrap_or(duration - 0.05);
    let latest=(duration-0.15).max(0.0);
    let mix_out=(if now { earliest } else { (end-length).max(earliest) }).min(latest);
    length=length.min((duration-mix_out-0.02).max(0.02));
    if let Some(n)=next{length=length.min(n.duration.max(0.02));}

    let next_start=next.map(|n|n.first_sound.max(0.0).min((n.duration-length-0.1).max(0.0))).filter(|s|*s>0.4).unwrap_or(0.0);
    Transition { mix_out, length, next_start, cut: true, ..Transition::plain(duration, 0.0) }
}

// ────────── порядок ──────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Energy {
    Flat,
    Up,
    Down,
}
impl Energy {
    pub fn parse(s: &str) -> Energy {
        match s {
            "up" => Energy::Up,
            "down" => Energy::Down,
            _ => Energy::Flat,
        }
    }
}

/// Насколько плохо next идёт после cur: темп важнее всего, потом тональность, громкость и энергия.
pub fn cost(cur: &Analysis, next: &Analysis, energy: Energy) -> f64 {
    let tempo = match (cur.reliable_beat(), next.reliable_beat()) {
        (true, true) => {
            let r = cur.bpm / next.bpm;
            let p = [r, r * 2.0, r / 2.0].map(|x| x.ln().abs()).into_iter().fold(f64::MAX, f64::min) * 100.0;
            if p <= 3.0 {
                p / 3.0
            } else if p <= 9.0 {
                1.0 + (p - 3.0) / 3.0
            } else {
                3.0 + (p - 9.0) / 4.0
            }
        }
        (a, b) => if a == b { 1.0 } else { 3.0 },
    };
    let de = next.energy - cur.energy;
    let mood = match energy {
        Energy::Flat => de.abs() * 2.0,
        Energy::Up => if de < 0.0 { -de * 5.0 } else { (de - 0.08).abs() * 1.5 },
        Energy::Down => if de > 0.0 { de * 5.0 } else { (de + 0.08).abs() * 1.5 },
    };
    tempo.min(6.0) + key_distance(cur, next).min(4.0) * 0.6 + mood
}

/// Кого из ближайших поставить следующим. Переставляем только при заметном выигрыше: очередь — выбор человека.
pub fn pick_next(cur: &Analysis, ahead: &[Option<Analysis>], energy: Energy) -> usize {
    let Some(Some(first)) = ahead.first() else { return 0 };
    let base = cost(cur, first, energy);
    let best = ahead
        .iter()
        .enumerate()
        .filter_map(|(i, a)| Some((i, cost(cur, a.as_ref()?, energy) + 0.2 * i as f64)))
        .min_by(|a, b| a.1.total_cmp(&b.1));
    match best {
        Some((i, c)) if base - c >= 0.7 => i,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn a(bpm: f64) -> Analysis {
        let bar = if bpm > 0.0 { 240.0 / bpm } else { 2.0 };
        Analysis {
            duration: 200.0,
            bpm,
            confidence:0.9,grid_stability:1.0,downbeat_strength:0.2,
            downbeat: 0.5,
            phrase: 0.5,
            intro_end: 0.5 + bar * 8.0,
            outro_start: 0.5 + ((170.0f64 - 0.5) / bar).floor() * bar,
            last_loud: 195.0,
            key: 0,
            energy: 0.5,
            lufs: -9.0,
            ..Default::default()
        }
    }
    const O: Options = Options { bars: 8, match_tempo: true, key_lock: true, style: None };
    fn on_grid(t: f64, origin: f64, step: f64) -> bool {
        let r = ((t - origin) / step).fract().abs();
        !(0.001..=0.999).contains(&r)
    }

    #[test]
    fn close_tempos_blend_on_the_bar() {
        let (c, n) = (a(124.0), a(128.0));
        let p = plan(Some(&c), 200.0, Some(&n), O, 0.0, false);
        assert_eq!((p.style, p.matched, p.bars), (Style::Blend, true, 8));
        assert!((p.rate - 124.0 / 128.0).abs() < 1e-9);
        assert!(on_grid(p.mix_out, c.downbeat, c.bar()));
        assert!(on_grid(p.next_start, n.downbeat, n.bar()));
        // бас нового входит в середине перехода — там, где у старого началась концовка
        assert!((p.next_start + p.length * p.rate / 2.0 - n.intro_end).abs() < n.bar());
        assert!((p.mix_out + p.length / 2.0 - c.outro_start).abs() <= c.bar() * 2.5);
        assert!(p.end() < 200.0);
    }
    #[test]
    fn half_tempo_is_matched() {
        assert!((match_rate(87.0, 174.0, true).unwrap() - 1.0).abs() < 1e-9);
        assert!(match_rate(100.0, 125.0, true).is_none());
        assert!(match_rate(0.0, 125.0, true).is_none());
    }
    #[test]
    fn far_tempos_go_through_echo() {
        let c = a(90.0);
        let p = plan(Some(&c), 200.0, Some(&a(128.0)), O, 0.0, false);
        assert_eq!((p.style, p.rate), (Style::Echo, 1.0));
        assert!(on_grid(p.mix_out + p.in_delay, c.downbeat, c.bar()));
        assert!(p.end() <= 200.0);
    }
    #[test]
    fn clashing_keys_use_filter() {
        let n = Analysis { key: 6, ..a(124.0) };
        assert_eq!(plan(Some(&a(124.0)), 200.0, Some(&n), O, 0.0, false).style, Style::Filter);
    }
    #[test]
    fn mix_now_starts_soon() {
        let c = a(124.0);
        for style in [None, Some(Style::Echo), Some(Style::Cut)] {
            let p = plan(Some(&c), 200.0, Some(&a(125.0)), Options { style, ..O }, 40.0, true);
            assert!(p.mix_out > 40.5 && p.mix_out < 47.5, "{style:?}: {}", p.mix_out);
        }
        let p = plan(None, 200.0, None, O, 40.0, true);
        assert!(p.mix_out > 40.5 && p.mix_out < 43.0);
    }
    #[test]
    fn plan_always_fits_into_track() {
        for bpm in [0.0, 63.0, 90.0, 124.0, 175.0] {
            for nb in [0.0, 88.0, 126.0, 180.0] {
                for bars in [4, 8, 16, 32] {
                    for pos in [0.0, 100.0, 150.0, 185.0, 194.0] {
                        for now in [false, true] {
                            let (c, n) = (a(bpm), a(nb));
                            let p = plan(Some(&c), 200.0, Some(&n), Options { bars, ..O }, pos, now);
                            assert!(p.mix_out >= pos && p.length > 0.0 && p.end() <= 200.3, "{bpm}→{nb} {bars} {pos} {now}: {p:?}");
                            assert!(p.next_start >= 0.0 && p.next_start < 100.0);
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn order_prefers_tempo_and_respects_queue() {
        let c = a(124.0);
        let v = [Some(a(90.0)), Some(a(150.0)), Some(a(125.0))];
        assert_eq!(pick_next(&c, &v, Energy::Flat), 2);
        assert_eq!(pick_next(&c, &[Some(a(125.0)), Some(a(124.0))], Energy::Flat), 0);
        assert_eq!(pick_next(&c, &[None, Some(a(124.0))], Energy::Flat), 0);
    }
    #[test]
    fn energy_direction_matters() {
        let e = |x| Analysis { energy: x, ..a(124.0) };
        assert!(cost(&e(0.5), &e(0.6), Energy::Up) < cost(&e(0.5), &e(0.4), Energy::Up));
        assert!(cost(&e(0.5), &e(0.4), Energy::Down) < cost(&e(0.5), &e(0.6), Energy::Down));
    }
    #[test]
    fn rejects_uncertain_grid_and_limits_octave_overlap(){
        let c=a(124.0);let weak=Analysis{confidence:0.15,..a(126.0)};
        let unstable=Analysis{grid_stability:0.25,..a(126.0)};
        let ambiguous=Analysis{downbeat_strength:0.005,..a(126.0)};
        for n in [weak,unstable,ambiguous]{
            let p=plan(Some(&c),200.0,Some(&n),O,20.0,false);
            assert!(!p.matched&&p.style==Style::Fade&&p.rate==1.0);
        }
        for (c,n) in [(a(87.0),a(174.0)),(a(174.0),a(87.0))]{
            let p=plan(Some(&c),200.0,Some(&n),Options{bars:32,..O},20.0,false);
            assert!(p.matched&&p.bars<=4&&p.bars%2==0);
            let midpoint=p.next_start+p.length*p.rate/2.0;
            assert!(on_grid(midpoint,n.downbeat,n.bar()),"{p:?}");
        }
        let n=Analysis{duration:10.0,last_loud:9.5,intro_end:1.0,..a(125.0)};
        let p=plan(Some(&c),200.0,Some(&n),O,20.0,false);
        assert!(p.next_start+p.length*p.rate<=n.duration+0.001);
    }
    #[test]
    fn autonomous_choices_safe_and_adaptive(){
        let c=Analysis{energy:0.35,..a(124.0)};
        let flat=Analysis{energy:0.38,..a(125.0)};
        let up=Analysis{energy:0.50,..a(125.0)};
        let down=Analysis{energy:0.24,..a(125.0)};
        let clash=Analysis{energy:0.8,key:6,..a(127.0)};
        let different=a(90.0);
        let weak=Analysis{grid_stability:0.2,..a(125.0)};
        for (next,expected,bars,energy) in [(&flat,Style::Blend,8,"flat"),(&up,Style::Blend,4,"up"),(&down,Style::Blend,8,"down"),(&clash,Style::Filter,4,"up"),(&different,Style::Echo,1,"up"),(&weak,Style::Fade,0,"up")]{
            let p=plan_auto(Some(&c),200.0,Some(next),0.0,false);
            let d=p.auto.as_ref().unwrap();
            assert_eq!(p.style,expected,"{p:?}");assert_eq!(d.requested_bars,bars);assert_eq!(d.energy,energy);
            assert!(d.queue_preserved&&d.source=="full"&&p.end()<=200.0);
            let target=d.target_energy.unwrap();assert!((0.0..=1.0).contains(&target));assert!((target-c.energy).abs()<=(next.energy-c.energy).abs()+0.001);
            if p.matched{assert!(on_grid(p.mix_out,c.downbeat,c.bar()));assert!(on_grid(p.next_start,next.downbeat,next.bar()));}
        }
        let p=plan(Some(&c),200.0,Some(&flat),Options{bars:4,style:Some(Style::Cut),..O},0.0,false);
        assert!(p.auto.is_none()&&p.style==Style::Cut);
        assert!(plan_auto(None,100.0,None,1.0,false).auto.unwrap().target_energy.is_none());
    }
}
