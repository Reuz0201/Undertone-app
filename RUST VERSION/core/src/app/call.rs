//! Все команды интерфейса в одном месте.
use super::*;
use crate::remote;

impl App {
    /// Ошибка — готовый текст для человека.
    pub async fn call(self: &Arc<Self>, method: &str, a: Value) -> Result<Value, String> {
        let s = |k: &str| jstr(&a, k);
        let n = |k: &str| jint(&a, k);
        let u = |k: &str| jint(&a, k).max(0) as usize;
        let f = |k: &str| a[k].as_f64().unwrap_or(0.0);
        let on = |k: &str| jbool(&a, k);
        match method {
            "boot" => {
                return Ok(json!({
                    "version": crate::updater::Version::current().display(), "platform": self.host.platform(), "settings": self.settings(),
                    "account": self.account_view(), "state": self.state_view(), "queue": self.queue_view(), "auth": self.auth_view(),
                    "offline": self.offline_view(), "friends": self.friends_view(), "update": self.update_view(), "remote": self.remote_view(),
                    "reactions": social::REACTIONS, "dataDir": data_dir().to_string_lossy(),
                }))
            }

            // плеер
            "toggle" => self.toggle().await,
            "play" => {
                let ids = a["ids"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect());
                self.play_list(&s("list"), &s("id"), u("index"), ids, (n("source") as u8).into(), &s("label")).await?;
            }
            "playLiked" => self.play_liked(on("shuffle")),
            "playNext" => self.play_next(self.track(&s("id")).await?),
            "addQueue" => self.add_queue(self.track(&s("id")).await?),
            "next" => self.next(false).await,
            "prev" => self.prev().await,
            "seek" => self.seek(f("t")),
            "seekBy" => self.seek(self.position() + f("d")),
            "jump" => self.jump(u("n") + 1),
            "shuffle" => self.toggle_shuffle(),
            "repeat" => self.cycle_repeat(),
            "mute" => {
                let m = self.settings().muted;
                self.set_setting("Muted", json!(!m)).await?;
            }
            "volumeBy" => {
                let v = self.settings().volume;
                self.set_setting("Volume", json!((v + f("d")).clamp(0.0, 1.0))).await?;
            }
            "queueRemove" => {
                if self.st.lock().queue.remove_upcoming(u("i")) {
                    self.queue_edited();
                }
            }
            "queueMove" => {
                if self.st.lock().queue.move_upcoming(u("from"), u("to")) {
                    self.queue_edited();
                }
            }
            "queueClear" => {
                self.st.lock().queue.clear_upcoming();
                self.queue_edited();
            }
            "wave" => {
                let seeds: Vec<String> = a["seeds"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
                if seeds.is_empty() { self.start_my_wave().await } else { self.start_wave(seeds, &s("label")).await }
            }
            "like" => {
                let id = s("id");
                let t = if id.is_empty() { self.st.lock().queue.current().cloned().ok_or("ничего не играет")? } else { self.track(&id).await? };
                self.toggle_like(t).await;
            }
            "dislike" => self.dislike().await,
            "sleep" => self.set_sleep(n("minutes")),
            "devices" => {
                let d = tokio::task::spawn_blocking(crate::audio::output::devices).await.unwrap_or_default();
                return Ok(json!({"devices": d, "current": self.settings().output_device_id, "active": self.engine.device_name()}));
            }

            // каталог
            "liked" => {
                let s = self.st.lock();
                return Ok(json!({"list": "liked", "tracks": s.liked, "loading": s.liked_loading}));
            }
            "search" => return self.search(&s("q")).await,
            "searchMore" => return self.search_more(&s("q"), &s("kind"), u("page")).await,
            "quick" => return self.quick(&s("q")).await,
            "page" => return self.page(&s("kind"), &s("id"), n("owner")).await,
            "track" => return Ok(json!(self.track(&s("id")).await?)),
            "playlists" => return self.playlists().await,
            "playlist" => return self.playlist_edit(&s("op"), &a).await,
            "library" => return self.spotify_library(&s("what")).await,
            "save" => return self.spotify_save(&s("uri"), on("on")).await,
            "mixes" => return self.mixes().await,
            "history" => return Ok(self.history_view()),
            "historyClear" => self.clear_history(),
            "smart" => return Ok(self.smart_view()),
            "smartPreview" => return self.smart_preview(&a),
            "smartSave" => return self.smart_save(&a),
            "smartDelete" => self.smart_delete(&s("id")),
            "local" => return Ok(self.local_view()),
            "localAdd" => self.local_folder(&s("path"), true)?,
            "localRemove" => self.local_folder(&s("path"), false)?,
            "localScan" => self.scan_local(false),
            "offline" => self.offline_toggle(&s("key"), &s("title"))?,
            "lyrics" => return self.lyrics(&s("id")).await,
            "translate" => return self.translate(&s("id")).await,
            "recap" => return self.recap(&s("id")).await,

            // DJ
            "dj" => return Ok(self.dj_view()),
            "djNow" => self.dj_now(),

            // друзья
            "room" => match s("do").as_str() {
                "join" => self.join_room(),
                "leave" => self.leave_room(true),
                "host" => self.host_only(on("on")),
                _ => {}
            },
            "react" => self.react(&s("emoji")),
            "friendsCode" => {
                let c = s("code");
                let c = if c.trim().is_empty() { crate::friends::new_code() } else { c.trim().to_uppercase() };
                if !crate::friends::valid_code(&c) {
                    return Err("Это не похоже на код компании".into());
                }
                self.st.lock().settings.friends_enabled = true;
                self.set_setting("FriendsCode", json!(c)).await?;
            }
            "guest" => self.answer_guest(on("accept")),
            "remote" => return Ok(self.remote_view()),
            "remoteReset" => self.remote_reset().await,
            "qr" => return Ok(json!(remote::qr_svg(&s("text")))),

            // настройки
            "set" => self.set_setting(&s("key"), a["value"].clone()).await?,
            "cache" => {
                let c = self.cache.clone();
                let (used, files, pinned) = tokio::task::spawn_blocking(move || c.usage()).await.unwrap_or_default();
                return Ok(json!({"used": used, "files": files, "pinned": pinned, "max": self.cache.max()}));
            }
            "cacheClear" => {
                let c = self.cache.clone();
                let b = tokio::task::spawn_blocking(move || c.clear()).await.unwrap_or(0);
                self.toast(format!("Освободил {:.0} МБ", b as f64 / 1048576.0), 2.6);
            }
            "bug" => return self.report_bug(),
            "updateCheck" => self.check_update(true).await,
            "updateNow" if self.host.platform() == "android" => self.spawn(|a| async move { a.install_apk().await }),
            "updateNow" => self.restart_for_update(false),
            "openUrl" => {
                let url = s("url");
                if !url.starts_with("https://") && !url.starts_with("http://") {
                    return Err("не похоже на ссылку".into());
                }
                self.host.open_url(&url);
            }

            // Spotify
            "sdk" => return self.sdk_message(&a).await,
            "spotifyDevices" => {
                let api = self.api().ok_or("нет входа")?;
                let sp = api.spotify().ok_or("это не Spotify")?;
                let d = sp.devices().await.map_err(|e| e.message)?;
                let cur = self.st.lock().out.as_ref().map(|o| o.name().to_string());
                return Ok(json!({"devices": d.iter().map(|d| json!({"id": d.id, "name": d.name, "kind": d.kind, "active": d.active, "off": d.restricted})).collect::<Vec<_>>(), "current": cur}));
            }
            "spotifyDevice" => self.spotify_device(&s("id"), &s("name")).await?,
            "soloist" => {
                if a.get("key").is_some() {
                    self.set_soloist_key(&s("key"));
                }
                let path = crate::soloist::find(&self.settings().soloist_path);
                return Ok(json!({"path": path.map(|p| p.to_string_lossy().into_owned()), "key": self.soloist_key().is_some(), "download": crate::soloist::DOWNLOAD_PAGE, "keys": crate::soloist::KEY_PAGE, "supported": self.host.platform() != "android"}));
            }

            // вход
            "auth" => match s("service").as_str() {
                "" => self.show_auth(None, None),
                k => self.choose_service(Kind::parse(k)),
            },
            // войти заново, даже если вход есть (например, не хватает прав)
            "authAgain" => self.show_auth(Some(Kind::parse(&s("service"))), None),
            "authCancel" => self.hide_auth(),
            "authToken" => self.save_yandex_token(&s("token"))?,
            "authKey" => match s("id").as_str() {
                "" => self.ask_key(Kind::parse(&s("service")), None),
                id => self.save_key(Kind::parse(&s("service")), id, &s("secret"))?,
            },
            "switch" => {
                let k = Kind::parse(&s("service"));
                self.spawn(|a| async move { a.switch_to(k).await });
            }
            "retry" => {
                let k = self.st.lock().service;
                if let Some((k, t)) = k.and_then(|k| Some((k, self.tokens(k).access()?))) {
                    self.connect(k, t).await;
                }
            }
            "logout" => self.logout().await,
            _ => return Err(format!("нет команды {method}")),
        }
        Ok(Value::Null)
    }

    /// Кадр визуализации: спектр (mode 0) или волна (mode 1), n столбиков.
    pub fn viz(&self, mode: u8, n: usize) -> Vec<u8> {
        self.engine.set_viz(true);
        if mode == 1 { self.engine.shared.analyzer.wave(n.min(1024)) } else { self.engine.shared.analyzer.bands(n.min(256)) }
    }
}
