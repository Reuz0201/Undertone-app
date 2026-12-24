//! Обновление без вопросов: скачал, разложил, перезапустился в конце трека и продолжил с того же места.
use super::*;
use crate::updater::{self, Release, Version};

#[derive(Default)]
pub(crate) struct Update {
    pub(crate) restart_pending: bool,
    since: Option<Instant>,
    busy: bool,
    /// Вышедшая версия для Android: ждёт, пока нажмут «Обновить».
    apk: Option<Release>,
    view: Value,
}

impl App {
    fn repo(&self) -> Option<String> {
        self.env.lock().get("update_repo").or_else(|| option_env!("UNDERTONE_UPDATE_REPO").map(String::from)).filter(|r| r.contains('/'))
    }
    pub(crate) fn bug_repo(&self) -> String {
        self.repo().unwrap_or_else(|| updater::DEFAULT_REPO.into())
    }
    pub(crate) fn start_updater(self: &Arc<Self>) {
        let v = Version::current().display();
        if let Some(b) = self.launch.rolled_back.as_deref().and_then(Version::parse) {
            self.toast(format!("Версия {} не запустилась, вернул {v}. Её больше не предложу.", b.display()), 8.0);
        } else if self.launch.updated {
            self.toast(format!("Установлена версия {v}"), 4.0);
        }
        self.spawn(|a| async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            updater::mark_healthy(&a.launch.app_dir);
        });
        if self.repo().is_none() {
            return;
        }
        self.spawn(|a| async move {
            loop {
                a.check_update(false).await;
                tokio::time::sleep(Duration::from_secs(300)).await;
                let late = a.st.lock().update.since.is_some_and(|t| t.elapsed() > Duration::from_secs(1800));
                if late {
                    a.restart_for_update(false);
                }
            }
        });
    }
    pub(crate) fn update_view(&self) -> Value {
        self.st.lock().update.view.clone()
    }
    fn show_update(&self, v: Value) {
        self.st.lock().update.view = v.clone();
        self.host.emit("update", v);
    }
    pub(crate) async fn check_update(self: &Arc<Self>, loud: bool) {
        let Some(repo) = self.repo() else {
            if loud {
                self.toast("Эта сборка сделана вручную и сама не обновляется", 3.0);
            }
            return;
        };
        let beta = {
            let s = self.st.lock();
            if s.update.busy || s.update.restart_pending {
                return;
            }
            s.settings.beta_updates
        };
        match updater::check(&repo, beta).await {
            Ok(Some(r)) if self.host.platform() == "android" => {
                // ставит сама система и спрашивает разрешение, поэтому начинаем только по кнопке
                let new = {
                    let mut s = self.st.lock();
                    let new = s.update.apk.as_ref() != Some(&r);
                    s.update.apk = Some(r.clone());
                    new
                };
                if new || loud {
                    self.show_update(json!({"version": r.version.display(), "notes": r.notes, "apk": true, "open": loud}));
                }
            }
            Ok(None) if self.host.platform() == "android" => {
                updater::forget_apk();
                if self.st.lock().update.apk.take().is_some() {
                    self.show_update(Value::Null);
                }
                if loud {
                    self.toast("Стоит последняя версия", 2.6);
                }
            }
            Ok(Some(r)) => self.install(r).await,
            Ok(None) if loud => self.toast("Стоит последняя версия", 2.6),
            Err(e) => {
                warn(format!("Проверка обновлений: {e}"));
                if loud {
                    self.toast(e, 3.0);
                }
            }
            _ => {}
        }
    }
    /// Android: скачать apk и открыть системное окно установки. Чужой ключ система не пропустит.
    pub(crate) async fn install_apk(self: &Arc<Self>) {
        let r = {
            let mut s = self.st.lock();
            if s.update.busy {
                return;
            }
            let Some(r) = s.update.apk.clone() else { return };
            s.update.busy = true;
            r
        };
        let show = |status: String, p: f64, busy: bool| self.show_update(json!({"version": r.version.display(), "notes": r.notes, "apk": true, "status": status, "progress": p, "busy": busy}));
        show("Скачиваю…".into(), 0.0, true);
        let last = Mutex::new(Instant::now());
        let res = async {
            let file = updater::download_apk(&r, |p| {
                let mut l = last.lock();
                if l.elapsed() > Duration::from_millis(150) {
                    *l = Instant::now();
                    show(format!("Скачиваю… {:.0}%", p * 100.0), p, true);
                }
            })
            .await?;
            // при установке система закроет приложение без предупреждения
            self.save_session(false);
            let host = self.host.clone();
            tokio::task::spawn_blocking(move || host.install_apk(&file)).await.map_err(|e| e.to_string())?
        }
        .await;
        self.st.lock().update.busy = false;
        match res {
            Ok(()) => show("Скачано. Подтверди установку в окне Android.".into(), 1.0, false),
            Err(e) => {
                error(format!("Обновление не установилось: {e}"));
                show(format!("Не вышло обновиться: {}", short(&e)), 0.0, false);
            }
        }
    }
    async fn install(self: &Arc<Self>, r: Release) {
        if !cfg!(windows) {
            return self.show_update(json!({"version": r.version.display(), "notes": r.notes, "url": r.page, "manual": true}));
        }
        self.st.lock().update.busy = true;
        let v = r.version.display();
        info(format!("Вышла версия {v}, обновляюсь"));
        let base = json!({"version": v, "notes": if r.beta && !r.title.is_empty() { format!("{}\n\n{}", r.title, r.notes) } else { r.notes.clone() }});
        let show = |status: String, p: f64, ready: bool| {
            let mut x = base.clone();
            x["status"] = status.into();
            x["progress"] = p.into();
            x["ready"] = ready.into();
            self.show_update(x);
        };
        show("Скачиваю…".into(), 0.0, false);
        let last = Mutex::new(Instant::now());
        let dir = self.launch.app_dir.clone();
        let res = async {
            let files = updater::download(&r, |p| {
                let mut l = last.lock();
                if l.elapsed() > Duration::from_millis(150) {
                    *l = Instant::now();
                    show(format!("Скачиваю… {:.0}%", p * 100.0), p, false);
                }
            })
            .await?;
            tokio::task::spawn_blocking(move || updater::apply(&files, &dir)).await.map_err(|e| e.to_string())?
        }
        .await;
        if let Err(e) = res {
            error(format!("Обновление не установилось: {e}"));
            self.st.lock().update.busy = false;
            return show(format!("Не вышло обновиться: {}. Попробую позже", short(&e)), 0.0, false);
        }
        updater::mark_installed(r.version);
        let playing = {
            let mut s = self.st.lock();
            s.update.restart_pending = true;
            s.update.since = Some(Instant::now());
            s.playing
        };
        show(if playing { "Готово. Перезапущусь, когда кончится трек, и продолжу".into() } else { "Готово, перезапускаюсь…".into() }, 1.0, true);
        if !playing {
            self.paused_for_update();
        }
    }
    /// Музыка не играет — перезапуск никому не помешает. Три секунды на «передумал».
    pub(crate) fn paused_for_update(self: &Arc<Self>) {
        if !self.st.lock().update.restart_pending {
            return;
        }
        self.spawn(|a| async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if !a.st.lock().playing {
                a.restart_for_update(false);
            }
        });
    }
    pub(crate) fn restart_instead_of_next(self: &Arc<Self>) -> bool {
        let go = {
            let s = self.st.lock();
            s.update.restart_pending && !s.room.inside
        };
        if go {
            self.restart_for_update(true);
        }
        go
    }
    pub(crate) fn restart_for_update(self: &Arc<Self>, at_next: bool) {
        let playing = {
            let mut s = self.st.lock();
            if !std::mem::take(&mut s.update.restart_pending) {
                return;
            }
            s.playing || at_next
        };
        self.save_session(at_next);
        let mut args = vec!["--updated".to_string(), std::process::id().to_string()];
        if playing {
            args.push("--resume-play".into());
        }
        self.host.restart(args);
    }
}
