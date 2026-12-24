//! Вход, выход и переключение между сервисами.
use super::*;
use crate::smart;
use tokio::task::AbortHandle;

#[derive(Default)]
pub(crate) struct Auth {
    task: Option<AbortHandle>,
    /// Что показано на экране входа; Null — закрыт.
    view: Value,
}

impl App {
    pub(crate) fn auth_view(&self) -> Value {
        self.st.lock().auth.view.clone()
    }
    fn set_auth(&self, v: Value) {
        self.st.lock().auth.view = v.clone();
        self.host.emit("auth", v);
    }
    fn patch_auth(&self, add: Value) {
        let v = {
            let mut s = self.st.lock();
            if let (Some(v), Some(a)) = (s.auth.view.as_object_mut(), add.as_object()) {
                v.extend(a.clone());
            }
            s.auth.view.clone()
        };
        self.host.emit("auth", v);
    }
    /// None — экран выбора сервиса.
    pub(crate) fn show_auth(self: &Arc<Self>, k: Option<Kind>, reason: Option<String>) {
        let cancelable = {
            let mut s = self.st.lock();
            if let Some(t) = s.auth.task.take() {
                t.abort();
            }
            s.account.is_some()
        };
        let services: Vec<Value> = Kind::all().into_iter().map(|k| json!({"id": k.id(), "title": k.title(), "connected": self.tokens(k).access().is_some()})).collect();
        self.set_auth(json!({"open": true, "service": k.map(|k| k.id()), "title": k.map(|k| k.title()), "cancelable": cancelable, "reason": reason, "services": services}));
        let Some(k) = k else { return };
        let a = self.clone();
        let task = self.rt.spawn(async move {
            match k {
                Kind::Yandex => a.yandex_flow().await,
                k => a.browser_flow(k).await,
            }
        });
        self.st.lock().auth.task = Some(task.abort_handle());
    }
    pub(crate) fn hide_auth(&self) {
        let task = self.st.lock().auth.task.take();
        if let Some(t) = task {
            t.abort();
        }
        self.set_auth(Value::Null);
    }
    pub(crate) fn choose_service(self: &Arc<Self>, k: Kind) {
        match self.tokens(k).access() {
            Some(_) => {
                self.hide_auth();
                self.spawn(|a| async move { a.switch_to(k).await });
            }
            None => self.show_auth(Some(k), None),
        }
    }
    async fn yandex_flow(self: Arc<Self>) {
        loop {
            self.patch_auth(json!({"code": null, "status": "Получаю код…"}));
            let r = async {
                let c = auth::yandex_code().await?;
                self.patch_auth(json!({"code": c.user_code, "url": c.url, "status": "Жду подтверждения…"}));
                auth::yandex_wait(&c).await
            }
            .await;
            match r {
                Ok(t) => {
                    self.tokens(Kind::Yandex).save(&t);
                    return self.finish_auth(Kind::Yandex, t.access);
                }
                Err(e) if e.code == "expired_token" => {}
                Err(e) => {
                    warn(format!("Вход по коду: {}", e.message));
                    self.patch_auth(json!({"status": format!("Ошибка: {}. Повтор через 5 секунд…", short(&e.message))}));
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }
    async fn browser_flow(self: Arc<Self>, k: Kind) {
        let app = if k == Kind::Spotify { auth::spotify_app(&self.env) } else { auth::soundcloud_app(&self.env) };
        let Some(app) = app else { return self.ask_key(k, None) };
        self.patch_auth(json!({"key": null, "retry": false, "status": "Открываю браузер…"}));
        let a = self.clone();
        let r = app
            .sign_in(move |url| {
                a.patch_auth(json!({"url": url, "status": "Жду, пока ты разрешишь доступ в браузере…"}));
                a.host.open_url(&url);
            })
            .await;
        match r {
            Ok(t) => {
                // старая версия прав не записывала, а нам нужно знать, чего не хватает
                let t = crate::envfile::OAuthToken { scope: t.scope.or_else(|| (k == Kind::Spotify).then(|| auth::SPOTIFY_SCOPES.to_string())), ..t };
                self.tokens(k).save(&t);
                self.finish_auth(k, t.access);
            }
            Err(e) if e.code == "invalid_client" => self.ask_key(k, Some(format!("{} не принял этот ключ. Проверь его и вставь ещё раз.", k.title()))),
            Err(e) => {
                warn(format!("Вход в {}: {}", k.title(), e.message));
                self.patch_auth(json!({"status": format!("Не получилось: {}", short(&e.message)), "retry": true}));
            }
        }
    }
    pub(crate) fn ask_key(&self, k: Kind, reason: Option<String>) {
        let sp = k == Kind::Spotify;
        let app = if sp { auth::spotify_app(&self.env) } else { auth::soundcloud_app(&self.env) };
        self.patch_auth(json!({"status": null, "retry": false, "key": {
            "reason": reason,
            "secret": !sp,
            "id": app.map(|a| a.client_id),
            "redirect": if sp { auth::SPOTIFY_REDIRECT } else { auth::SOUNDCLOUD_REDIRECT },
            "dashboard": if sp { "https://developer.spotify.com/dashboard" } else { "https://soundcloud.com/you/apps" },
        }}));
    }
    pub(crate) fn save_key(self: &Arc<Self>, k: Kind, id: &str, secret: &str) -> Result<(), String> {
        let (id, secret) = (id.trim(), secret.trim());
        if id.len() < 8 || id.contains(' ') {
            return Err("Это не похоже на Client ID, скопируй его со страницы приложения целиком".into());
        }
        if k == Kind::Spotify {
            self.env.lock().set(&[("spotify_client_id", id.into())]);
        } else if secret.is_empty() {
            return Err("SoundCloud без Client Secret не пускает, вставь и его".into());
        } else {
            self.env.lock().set(&[("soundcloud_client_id", id.into()), ("soundcloud_client_secret", crate::envfile::protect(secret))]);
        }
        self.show_auth(Some(k), None);
        Ok(())
    }
    pub(crate) fn save_yandex_token(self: &Arc<Self>, text: &str) -> Result<(), String> {
        let t = text.trim().trim_start_matches("access_token").trim_start_matches([':', '=', ' ']).trim();
        if t.len() < 20 {
            return Err("Это не похоже на токен Яндекса".into());
        }
        self.tokens(Kind::Yandex).save(&crate::envfile::OAuthToken { access: t.into(), refresh: Some(String::new()), ..Default::default() });
        self.finish_auth(Kind::Yandex, t.into());
        Ok(())
    }
    fn finish_auth(self: &Arc<Self>, k: Kind, token: String) {
        info(format!("Вход выполнен: {}", k.title()));
        self.st.lock().auth.task = None; // это мы сами: прерывать себя не надо
        self.hide_auth();
        self.toast(format!("Вход в {} выполнен", k.title()), 2.6);
        self.spawn(|a| async move {
            a.reset(true);
            a.connect(k, token).await;
        });
    }

    pub(crate) async fn switch_to(self: &Arc<Self>, k: Kind) {
        let same = {
            let s = self.st.lock();
            s.account.is_some() && s.service == Some(k)
        };
        if same {
            return;
        }
        let Some(t) = self.tokens(k).access() else { return self.show_auth(Some(k), None) };
        self.reset(true);
        self.connect(k, t).await;
        let name = self.st.lock().account.as_ref().map(|a| a.name.clone());
        if let Some(n) = name {
            self.toast(format!("{} · {n}", k.title()), 2.6);
        }
    }
    pub(crate) async fn connect(self: &Arc<Self>, k: Kind, token: String) {
        let api = self.make_service(k, token);
        let gen = {
            let mut s = self.st.lock();
            s.connect_gen += 1;
            s.service = Some(k);
            s.api = Some(api.clone());
            s.connecting = true;
            s.account_note = "Подключение…".into();
            s.settings.active_service = k.id().into();
            s.connect_gen
        };
        self.save_later(SAVE_SETTINGS);
        self.changed(ACCOUNT);
        let r = api.account().await;
        if self.st.lock().connect_gen != gen {
            return;
        }
        let acc = match r {
            Ok(a) => a,
            Err(e) => {
                {
                    let mut s = self.st.lock();
                    s.connecting = false;
                    s.account_note = short(&e.message);
                }
                self.changed(ACCOUNT);
                if e.unauthorized() {
                    warn(format!("Токен {} отклонён, нужен повторный вход", k.title()));
                    return self.show_auth(Some(k), Some(format!("Сохранённый вход в {} больше не работает, войди заново.", k.title())));
                }
                error(format!("Не удалось подключиться к {}: {e}", k.genitive()));
                self.toast(format!("Нет связи с {}: {}", k.title(), short(&e.message)), 4.0);
                return self.offline_start(k).await;
            }
        };
        self.account_ready(k, acc).await;
        self.load_liked(gen).await;
    }
    /// Сервера нет, но человек уже входил: показываем его музыку с диска.
    async fn offline_start(self: &Arc<Self>, k: Kind) {
        let last = {
            let s = self.st.lock();
            let v = s.settings.extra.get("LastUid").and_then(|v| v[k.id()].as_i64());
            v.map(|uid| (uid, s.settings.account_names.get(k.id()).cloned().unwrap_or_default()))
        };
        let Some((uid, name)) = last else { return };
        self.account_ready(k, Account { uid, name, has_plus: true, ..Default::default() }).await;
        let gen = {
            let mut s = self.st.lock();
            s.account_note = "Нет сети: играет скачанное".into();
            s.connect_gen
        };
        self.changed(ACCOUNT);
        if let Some((rev, l)) = store::load_library(uid) {
            self.set_liked(rev, l);
        }
        // появится сеть — подключимся сами
        self.spawn(|a| async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                if a.st.lock().connect_gen != gen {
                    return;
                }
                let Some(api) = a.api() else { return };
                if let Ok(acc) = api.account().await {
                    {
                        let mut s = a.st.lock();
                        s.account_note = note(k, &acc);
                        s.account = Some(acc);
                    }
                    a.changed(ACCOUNT);
                    a.toast("Сеть вернулась", 2.0);
                    a.load_liked(gen).await;
                    return;
                }
            }
        });
    }
    async fn account_ready(self: &Arc<Self>, k: Kind, acc: Account) {
        let uid = acc.uid;
        let name = if acc.name.trim().is_empty() { acc.login.clone() } else { acc.name.clone() };
        let (history, stats, offline) = tokio::task::spawn_blocking(move || (store::load_history(uid), PlayStats::load(uid), Offline::load(uid))).await.unwrap_or_default();
        let folders = {
            let mut s = self.st.lock();
            s.connecting = false;
            s.account_note = note(k, &acc);
            s.settings.account_names.insert(k.id().into(), name.clone());
            let last = s.settings.extra.entry("LastUid").or_insert_with(|| json!({}));
            last[k.id()] = uid.into();
            s.account = Some(Account { name, ..acc.clone() });
            s.history = history;
            s.stats = stats;
            s.offline = offline;
            !s.settings.local_folders.is_empty()
        };
        self.cache.set_pinned(self.st.lock().offline.pinned());
        self.save_later(SAVE_SETTINGS);
        self.hide_auth();
        self.changed(ACCOUNT | OFFLINE | STATE | QUEUE | FRIENDS);
        if k == Kind::Yandex && !acc.has_plus {
            self.toast("Без подписки Плюс Яндекс отдаёт только 30-секундные фрагменты", 5.0);
        }
        self.announce_recap();
        self.apply_remote().await;
        self.apply_friends();
        self.restore_session().await;
        if folders && self.st.lock().scanning.is_none() {
            self.scan_local(true);
        }
        if let Some(sp) = self.api().and_then(|a| a.spotify().cloned()) {
            let granted = self.tokens(k).scope();
            let missing = auth::missing_scopes(granted.as_deref());
            if missing.as_ref().is_none_or(|m| !m.is_empty()) {
                self.host.emit("scopes", json!({"missing": missing}));
            }
            drop(sp);
        }
    }
    async fn load_liked(self: &Arc<Self>, gen: u64) {
        let (Some(api), Some(uid)) = (self.api(), self.st.lock().account.as_ref().map(|a| a.uid)) else { return };
        let cached = tokio::task::spawn_blocking(move || store::load_library(uid)).await.ok().flatten();
        self.st.lock().liked_loading = true;
        let old = match cached {
            Some((rev, l)) => {
                self.set_liked(rev, l.clone());
                l
            }
            None => vec![],
        };
        let r = async {
            let (rev, ids) = api.liked_ids().await?;
            Ok::<_, crate::api::ApiError>((rev, store::merge_library(&api, &ids, old).await?))
        }
        .await;
        if self.st.lock().connect_gen != gen {
            return;
        }
        self.st.lock().liked_loading = false;
        match r {
            Ok((rev, l)) => {
                self.set_liked(rev, l);
                self.save_later(SAVE_LIBRARY);
            }
            Err(e) => {
                warn(format!("«Мне нравится» не обновился: {e}"));
                let empty = self.st.lock().liked.is_empty();
                self.host.emit("liked", json!({"error": if empty { short(&e.message) } else { String::new() }}));
            }
        }
    }
    fn set_liked(self: &Arc<Self>, rev: i64, l: Vec<Track>) {
        let same = {
            let mut s = self.st.lock();
            let same = s.liked.len() == l.len() && s.liked.iter().zip(&l).all(|(a, b)| a.id == b.id);
            s.liked_rev = rev;
            s.liked_ids = l.iter().map(|t| t.id.clone()).collect();
            s.liked = l;
            same
        };
        if !same || self.st.lock().liked.is_empty() {
            self.host.emit("liked", json!({}));
        }
        self.changed(STATE);
        self.liked_changed();
    }
    /// keep — переключение, а не выход: история и «продолжить с места» остаются.
    pub(crate) fn reset(self: &Arc<Self>, keep: bool) {
        if keep {
            self.save_session(false);
            self.save.fetch_or(SAVE_HISTORY | SAVE_STATS, AcqRel);
        }
        self.leave_room(false);
        self.stop();
        self.flush();
        self.reset_output();
        {
            let mut s = self.st.lock();
            s.connect_gen += 1;
            s.prefetch_gen += 1;
            s.queue.clear();
            s.wave = None;
            s.label.clear();
            s.resume_at = None;
            s.api = None;
            s.account = None;
            s.history.clear();
            s.liked.clear();
            s.liked_ids.clear();
            s.lists.clear();
            s.offline = Offline::default();
            s.offline_queue.clear();
            s.lossless_failures = 0;
            s.palette = Default::default();
            s.remote = None;
        }
        self.apply_friends();
        self.host.emit("liked", json!({}));
        self.changed(ACCOUNT | STATE | QUEUE | OFFLINE | FRIENDS);
    }
    pub(crate) async fn logout(self: &Arc<Self>) {
        let (k, uid) = {
            let s = self.st.lock();
            (s.service, s.account.as_ref().map(|a| a.uid))
        };
        let Some(k) = k else { return };
        self.reset(false);
        self.tokens(k).clear();
        if let Some(u) = uid {
            store::forget(u);
        }
        {
            let mut s = self.st.lock();
            s.settings.account_names.remove(k.id());
            if let Some(l) = s.settings.extra.get_mut("LastUid").and_then(|v| v.as_object_mut()) {
                l.remove(k.id());
            }
        }
        self.save_later(SAVE_SETTINGS);
        for o in Kind::all().into_iter().filter(|o| *o != k) {
            if let Some(t) = self.tokens(o).access() {
                self.toast(format!("Ты вышел из {}, переключаюсь на {}", k.genitive(), o.title()), 3.0);
                return self.connect(o, t).await;
            }
        }
        self.show_auth(None, None);
    }
    pub fn account_view(&self) -> Value {
        let s = self.st.lock();
        let k = s.service.unwrap_or(Kind::Yandex);
        let api = s.api.as_ref();
        let services: Vec<Value> = Kind::all()
            .into_iter()
            .map(|x| json!({"id": x.id(), "title": x.title(), "name": s.settings.account_names.get(x.id()), "connected": self.tokens(x).access().is_some(), "active": Some(x) == s.service && s.api.is_some()}))
            .collect();
        json!({
            "in": s.account.is_some(),
            "connecting": s.connecting,
            "name": s.account.as_ref().map(|a| a.name.clone()),
            "avatar": s.account.as_ref().and_then(|a| a.avatar.clone()),
            "note": s.account_note,
            "service": k.id(),
            "title": k.title(),
            "genitive": k.genitive(),
            "wave": api.is_some_and(|a| a.has_wave()),
            "dislike": api.is_some_and(|a| a.has_dislike()),
            "lossless": api.is_some_and(|a| a.has_lossless()),
            "files": api.is_some_and(|a| a.has_files()),
            "services": services,
        })
    }
    pub(crate) fn smart_rules(&self) -> Vec<smart::SmartPlaylist> {
        let mut s = self.st.lock();
        if s.settings.smart_playlists.is_none() {
            s.settings.smart_playlists = Some(smart::defaults());
            self.save_later(SAVE_SETTINGS);
        }
        s.settings.smart_playlists.clone().unwrap_or_default()
    }
}
fn note(k: Kind, a: &Account) -> String {
    match (k, a.has_plus) {
        (Kind::Yandex, true) => "Яндекс Плюс",
        (Kind::Yandex, false) => "Без Плюса, только превью",
        (Kind::Spotify, true) => "Spotify Premium",
        (Kind::Spotify, false) => "Spotify без Premium: играть не даст",
        _ => "SoundCloud",
    }
    .into()
}
