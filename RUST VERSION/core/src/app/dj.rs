//! DJ-режим: анализ скачанного, умный порядок, план перехода, «свести сейчас».
use super::*;
use crate::audio::source::decode_mono;
use crate::dj::analysis::{self, Analysis};
use crate::dj::planner::{self, Energy, Options, Style};

impl App {
    /// Called only by the native desktop file picker, never remote RPC.
    pub async fn dj_bind_stems(self:&Arc<Self>,expected_id:&str,instrumental:PathBuf,vocals:PathBuf)->Result<(),String>{
        let (id,nonce)={
            let mut s=self.st.lock();
            let id=s.queue.current().filter(|t|t.origin()==Origin::Local).map(|t|t.id.clone()).ok_or("Сначала выберите локальный трек")?;
            if id!=expected_id{return Err("Трек изменился; выберите дорожки заново".into());}
            if s.dj.stem_pending.is_some(){return Err("Проверка дорожек уже выполняется".into());}
            s.dj.stem_pending=Some(id.clone());s.dj.stem_error=None;s.dj.stem_nonce=s.dj.stem_nonce.wrapping_add(1);(id,s.dj.stem_nonce)
        };
        let Some(master)=self.local.path(&id)else{let mut s=self.st.lock();if s.dj.stem_nonce==nonce{s.dj.stem_pending=None;}return Err("Локальный трек недоступен".into());};
        self.host.emit("dj",json!({}));
        let result=tokio::task::spawn_blocking(move||crate::dj::stems::StemBinding::validate(&master,&instrumental,&vocals)).await;
        let result=match result{Ok(Ok(v))=>Ok(v),Ok(Err(e))=>Err(e.to_owned()),Err(_)=>Err("Не удалось проверить дорожки".into())};
        {
            let mut s=self.st.lock();
            let same=s.dj.stem_nonce==nonce&&s.dj.stem_pending.as_deref()==Some(id.as_str())&&s.queue.current().is_some_and(|t|t.id==id&&t.origin()==Origin::Local);
            if s.dj.stem_nonce==nonce&&s.dj.stem_pending.as_deref()==Some(id.as_str()){s.dj.stem_pending=None;}
            if !same{return Err("Трек изменился; выберите дорожки заново".into());}
            match &result{
                Ok(binding)=>{
                    if s.dj.stem_bindings.len()>=16&&!s.dj.stem_bindings.contains_key(&id){
                        if let Some(key)=s.dj.stem_bindings.keys().next().cloned(){s.dj.stem_bindings.remove(&key);}
                    }
                    s.dj.stem_bindings.insert(id,binding.clone());
                }
                Err(e)=>{s.dj.stem_error=Some(e.clone());}
            }
        }
        self.forget_prepared();self.host.emit("dj",json!({}));
        result.map(|_|())
    }
    pub fn dj_clear_stems(self:&Arc<Self>){
        {
            let mut s=self.st.lock();
            if let Some(id)=s.queue.current().map(|t|t.id.clone()){s.dj.stem_bindings.remove(&id);if s.dj.stem_pending.as_deref()==Some(id.as_str()){s.dj.stem_pending=None;s.dj.stem_nonce=s.dj.stem_nonce.wrapping_add(1);}}
            s.dj.stem_error=None;
        }
        self.forget_prepared();self.host.emit("dj",json!({}));
    }
    fn dj_options(&self) -> Options {
        let s = self.st.lock();
        let c = &s.settings;
        Options {
            bars: c.dj_bars,
            match_tempo: c.dj_match_tempo,
            key_lock: c.dj_key_lock,
            style: match c.dj_style.as_str() {
                "blend" => Some(Style::Blend),
                "filter" => Some(Style::Filter),
                "echo" => Some(Style::Echo),
                "cut" => Some(Style::Cut),
                _ => None,
            },
        }
    }
    pub(crate) fn dj_setting(self: &Arc<Self>, key: &str, before: &Settings, after: &Settings) {
        self.st.lock().dj.ordered_for.clear();
        self.forget_prepared();
        if key == "DjMode" && before.dj_mode != after.dj_mode {
            let (room, ext) = {
                let s = self.st.lock();
                (s.room.inside, s.ext.is_some())
            };
            let text = match (after.dj_mode, room, ext) {
                (false, ..) => "DJ выключен",
                (_, true, _) => "DJ включится, когда выйдешь из комнаты: там треки у всех меняются одновременно",
                (_, _, true) => "DJ работает с Яндекс Музыкой, SoundCloud и своими файлами. Spotify играет сам, его не свести",
                _ => "DJ включён, дальше свожу сам",
            };
            self.toast(text, if room || ext { 4.5 } else { 2.4 });
        }
        if after.dj_mode {
            self.dj_kick();
            self.prefetch();
        }
        self.host.emit("dj", json!({}));
    }

    // ────────── анализ ──────────

    /// Нужен DJ (темп, фразы), выравниванию громкости (LUFS) и волне на экране. Каждый трек считается один раз, В экономном режиме — только для DJ.
    pub(crate) fn analyze_if_needed(self: &Arc<Self>, t: &Track) {
        let wanted = {
            let s = self.st.lock();
            s.settings.dj_mode || s.dj.now.is_some() || !s.settings.low_power
        };
        if wanted {
            self.analyze(t);
        }
    }
    fn dj_kick(self: &Arc<Self>) {
        let list = {
            let mut s = self.st.lock();
            let n = if !s.settings.dj_auto && s.settings.dj_smart_order { s.settings.dj_look_ahead } else { 1 };
            let mut v: Vec<Track> = s.queue.current().cloned().into_iter().collect();
            v.extend(s.queue.peek_ahead(n));
            v
        };
        list.iter().for_each(|t| self.analyze(t));
    }
    pub(crate) fn analyze(self: &Arc<Self>, t: &Track) {
        if t.origin() == Origin::Spotify || self.dj_store.get(&t.id).is_some() {
            return;
        }
        let Some(path) = self.cached_file(t) else { return };
        {
            let mut s = self.st.lock();
            if s.dj.failed.contains(&t.id) || !s.dj.pending.insert(t.id.clone()) {
                return;
            }
        }
        let t = t.clone();
        self.spawn(|a| async move {
            // по одному треку за раз: звук и интерфейс важнее
            let _one = a.dj_gate.acquire().await;
            let began = Instant::now();
            let r = tokio::task::spawn_blocking(move || {
                low_priority(true);
                let r = decode_mono(&path, analysis::RATE, analysis::MAX_SECS).map(|x| analysis::analyze(&x));
                low_priority(false);
                r
            })
            .await;
            a.st.lock().dj.pending.remove(&t.id);
            match r {
                Ok(Some(x)) => {
                    info(format!("DJ: «{}» — {:.2} BPM, {} {}, {} LUFS, вступление {:.0} с, концовка {:.0} с (за {} мс)", t.full_title(), x.bpm, x.key_name(), x.camelot(), x.lufs, x.intro_end, x.outro_start, began.elapsed().as_millis()));
                    info(format!("DJ grid: confidence={:.3}, stability={:.3}, downbeat={:.3}, reliable={}",x.confidence,x.grid_stability,x.downbeat_strength,x.reliable_beat()&&x.reliable_bar()));
                    a.dj_store.put(&t.id, x);
                    a.save_later(SAVE_DJ);
                    a.host.emit("dj", json!({}));
                }
                _ => {
                    a.st.lock().dj.failed.insert(t.id);
                }
            }
        });
    }

    // ────────── порядок ──────────

    /// Ставит следующим того из ближайших, кто лучше ляжет. Решает один раз за трек.
    fn dj_order(self: &Arc<Self>, cur: &Track, a: Option<&Analysis>, force: bool) {
        let (ahead, energy) = {
            let mut s = self.st.lock();
            if s.settings.dj_auto || !s.settings.dj_smart_order || s.settings.repeat == 2 || s.dj.ordered_for == cur.id || s.prepared.is_some() {
                return;
            }
            let v = s.queue.upcoming(s.settings.dj_look_ahead);
            let waiting = v.iter().any(|t| s.dj.pending.contains(&t.id));
            if !force && (waiting || a.is_none() || v.iter().any(|t| t.available && !s.dj.failed.contains(&t.id) && self.dj_store.get(&t.id).is_none())) {
                return;
            }
            s.dj.ordered_for = cur.id.clone();
            (v, Energy::parse(&s.settings.dj_energy))
        };
        let Some(a) = a.filter(|_| ahead.len() > 1) else { return };
        let v: Vec<Option<Analysis>> = ahead.iter().map(|t| self.dj_store.get(&t.id)).collect();
        let pick = planner::pick_next(a, &v, energy);
        if pick > 0 && self.st.lock().queue.move_upcoming(pick, 0) {
            info(format!("DJ: следующим поставлен «{}» (был {}-м)", ahead[pick].full_title(), pick + 1));
            self.toast(format!("DJ: дальше «{}», лучше ляжет по темпу и тональности", ahead[pick].full_title()), 3.2);
            self.queue_edited();
        }
    }

    // ────────── переход ──────────

    pub fn dj_now(self: &Arc<Self>) {
        let ok = {
            let mut s = self.st.lock();
            let next = s.queue.peek_next();
            if s.ext.is_some() || s.room.inside || !s.has_media || !s.playing {
                None
            } else {
                next.inspect(|_| s.dj.now = Some(Instant::now()))
            }
        };
        let Some(next) = ok else { return self.toast("Сейчас сводить нечего: нужен играющий трек и следующий в очереди", 3.0) };
        self.forget_prepared();
        self.prefetch();
        self.analyze(&next);
        self.changed(STATE);
        self.tick_note.notify_one();
    }
    pub(crate) fn dj_prepare(self: &Arc<Self>) {
        let (cur, prepared, now, sm, auto) = {
            let s = self.st.lock();
            let Some(c) = s.queue.current().cloned() else { return };
            (c, s.prepared.is_some(), s.dj.now, s.settings.dj_mode,s.settings.dj_auto)
        };
        let (progress,_,rate)=self.engine.mix_state();
        if progress >= 0.0 {
            return self.dj_announce();
        }
        // A second immediate beatmatch while the previous deck is still
        // returning to native BPM would target the wrong tempo.
        if (rate-1.0).abs()>0.003{return;}
        if prepared {
            return;
        }
        let (dur, pos) = (self.engine.duration(), self.engine.position());
        if dur <= 20.0 && now.is_none() {
            // джинглы и превью сводить нечего
            if dur > 5.0 && dur - pos < 6.0 && self.engine.buffered() >= 1.0 {
                self.prepare(Transition::plain(dur, 0.0), false);
            }
            return;
        }
        let a = self.dj_store.get(&cur.id);
        if a.is_none() {
            self.analyze(&cur);
        }
        let opt = self.dj_options();
        let rough = a.as_ref().map(|a| a.outro_start).filter(|o| *o > dur * 0.5).unwrap_or(dur - 8.0) - if auto {16.0}else{opt.bars as f64*2.0};
        if now.is_none() && sm {
            self.dj_order(&cur, a.as_ref(), pos > dur * 0.3 || pos > rough - 25.0);
            if pos < rough - 60.0 {
                return;
            }
        }
        let next = {
            let mut s = self.st.lock();
            s.queue.peek_next().filter(|n| n.available && s.prepare_failed.as_ref() != Some(&n.id))
        };
        let Some(next) = next else { return };
        let waited = now.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        if self.cached_file(&next).is_none() {
            if waited > 25.0 {
                self.st.lock().dj.now = None;
                self.toast("Следующий трек так и не скачался, свести не вышло", 3.0);
            }
            return;
        }
        let b = self.dj_store.get(&next.id);
        if b.is_none() {
            self.analyze(&next);
        }
        let busy = {
            let s = self.st.lock();
            (a.is_none() && s.dj.pending.contains(&cur.id)) || (b.is_none() && s.dj.pending.contains(&next.id))
        };
        let plan = if auto{planner::plan_auto(a.as_ref(),dur,b.as_ref(),pos,now.is_some())}else{planner::plan(a.as_ref(), dur, b.as_ref(), opt, pos, now.is_some())};
        if now.is_some() {
            if busy && waited < 6.0 {
                return;
            }
        } else if pos < plan.mix_out - 12.0 || self.engine.buffered() < 1.0 || (busy && pos < plan.mix_out - 4.0) {
            return;
        }
        if pos > plan.mix_out - 0.5 {
            return; // проскочили — доиграет и сменится обычным способом
        }
        info(format!(
            "DJ: в «{}» с {:.1} с, {:.1} с, {}, вход с {:.2} с, скорость {:.3}",
            next.full_title(),
            plan.mix_out,
            plan.length,
            plan.style.title(),
            plan.next_start,
            plan.rate
        ));
        self.prepare(plan, true);
    }
    fn dj_announce(self: &Arc<Self>) {
        let text = {
            let mut s = self.st.lock();
            let next = s.queue.peek_next();
            let Some(p) = s.prepared.as_mut().filter(|p| p.dj && !p.announced) else { return };
            p.announced = true;
            let bpm = self.dj_store.get(&p.id).filter(|a| a.has_beat()).map(|a| format!(" · {:.0} BPM", a.bpm * p.plan.rate)).unwrap_or_default();
            next.map(|n| format!("DJ: «{}»{bpm}", n.full_title()))
        };
        if let Some(t) = text {
            self.toast(t, 3.0);
        }
        self.changed(STATE);
    }

    /// Окно DJ: что играет, что дальше, план и где мы сейчас.
    pub fn dj_view(&self) -> Value {
        let (cur, next, on, room, ext, now, plan, busy, auto, stems) = {
            let mut s = self.st.lock();
            let cur = s.queue.current().cloned();
            let next = s.queue.peek_next();
            let busy = [&cur, &next].into_iter().flatten().any(|t| s.dj.pending.contains(&t.id));
            let stems=json!({"eligible":cur.as_ref().is_some_and(|t|t.origin()==Origin::Local),"linked":cur.as_ref().is_some_and(|t|s.dj.stem_bindings.contains_key(&t.id)),"pending":s.dj.stem_pending.is_some(),"error":s.dj.stem_error});
            (cur, next, s.settings.dj_mode, s.room.inside, s.ext.is_some(), s.dj.now.is_some(), s.prepared.as_ref().map(|p| p.plan.clone()), busy,s.settings.dj_auto,stems)
        };
        let deck = |t: &Option<Track>| {
            t.as_ref().map(|t| {
                let a = self.dj_store.get(&t.id);
                json!({"track": t, "a": a.map(|a| json!({
                    "bpm": a.bpm, "key": a.key_name(), "camelot": a.camelot(), "energy": a.energy, "lufs": a.lufs, "wave": a.wave,
                    "dur": a.duration, "introEnd": a.intro_end, "outroStart": a.outro_start, "phrase": a.phrase, "bar": a.bar(), "beat": a.has_beat(), "confidence": a.confidence, "gridStability": a.grid_stability, "downbeatStrength": a.downbeat_strength, "reliable": a.reliable_beat()&&a.reliable_bar(),
                }))})
            })
        };
        let (progress, _, rate) = self.engine.mix_state();
        let mut decision=plan.as_ref().and_then(|p|p.auto.clone());
        if let Some(info)=&mut decision{if info.source=="stems"&&!self.engine.stems_active(){info.source="full";}}
        let pos = self.position();
        let missing = next.as_ref().is_some_and(|n| self.cached_file(n).is_none());
        let status = if room {
            "На паузе: в комнате треки у всех меняются одновременно".to_string()
        } else if ext {
            "Spotify играет сам, его треки свести нельзя".into()
        } else if let (true, Some(p)) = (progress >= 0.0, &plan) {
            format!("Свожу: {}{}", p.style.title(), if p.matched { format!(", {} тактов", p.bars) } else { String::new() })
        } else if let Some(p) = &plan {
            format!("Переход «{}» через {}", p.style.title(), clock(p.mix_out - pos))
        } else if now {
            "Готовлю следующий трек…".into()
        } else if !on {
            "Выключен. Переходы как в настройках воспроизведения".into()
        } else if busy {
            "Слушаю треки: ищу бит, фразы и тональность…".into()
        } else if next.is_none() {
            "Дальше в очереди пусто".into()
        } else if missing {
            "Жду, пока скачается следующий трек".into()
        } else {
            "Готов. Переход начнётся ближе к концу трека".into()
        };
        json!({
            "on": on, "auto":auto, "stems":stems, "decision":decision, "cur": deck(&cur), "next": deck(&next), "pos": pos, "rate": rate, "progress": progress, "status": status, "now": now,
            "plan": plan.map(|p| json!({"mixOut": p.mix_out, "length": p.length, "nextStart": p.next_start, "rate": p.rate, "style": p.style, "title": p.style.title(), "matched": p.matched, "bars": p.bars})),
        })
    }
}

/// Анализ идёт потоком пониже приоритетом.
fn low_priority(_on: bool) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::*;
        SetThreadPriority(GetCurrentThread(), if _on { THREAD_PRIORITY_BELOW_NORMAL } else { THREAD_PRIORITY_NORMAL });
    }
}
