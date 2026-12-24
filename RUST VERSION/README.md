# Undertone 5 (Rust)

Плеер для Яндекс Музыки, Spotify и своих файлов. Одно ядро на Rust, приложение на Tauri 2 для Windows и Android.

## Просто запустить

`Undertone-win-x64\Undertone.exe`. Файл `WebView2Loader.dll` должен лежать рядом. Нужен WebView2: в Windows 11 он есть, в 10 почти всегда тоже.

Настройки и входы общие с версией на C# (`%LOCALAPPDATA%\Undertone`), поэтому **не держи обе версии открытыми сразу**. Проверить на чистых настройках:

```bat
set UNDERTONE_DATA=%TEMP%\undertone-test
Undertone-win-x64\Undertone.exe
```

## Собрать самому

Нужен [Rust](https://rustup.rs), он сам предложит Visual Studio Build Tools. Потом `start.bat`.

## Spotify

Нужен Premium и свой Client ID с [developer.spotify.com](https://developer.spotify.com/dashboard), приложение подскажет при входе. Если входил в старой версии, нажми Настройки → Spotify → «Войти заново»: новым возможностям нужны новые разрешения.

Чем играть, выбирается в настройках. «Сам решит» пробует по очереди:

1. **Soloist**, официальный плеер Spotify без окна. Его exe и ключ скачиваешь сам на сайте Spotify, ссылки есть в настройках.
2. **Встроенный плеер**, ничего ставить не надо.
3. **Приложение Spotify** на этом же компьютере, Undertone им управляет.

На телефоне работает только третий способ.

Чего Spotify не отдаёт никому: сами аудиофайлы. Поэтому DJ, эквалайзера и офлайна для него нет. Редакционные плейлисты самого Spotify (Discover Weekly и подобные) тоже закрыты, вместо них Undertone собирает свои миксы.

## exe и apk на GitHub

Сборки описаны в `ci/`. GitHub ищет их только в корне репозитория:

1. Скопируй `ci\*.yml` в `.github\workflows\`. Старые `release.yml` и `beta.yml` при этом заменятся, `ci.yml` проверяет версию на C#, его можно удалить.
2. Один раз создай ключ для apk: `powershell -ExecutionPolicy Bypass -File tools\new-android-key.ps1`, и положи его в секреты, скрипт скажет куда. Файл `.jks` сохрани.
3. `git tag v5.0.0` и `git push origin v5.0.0`. В релизе появятся zip, установщик и apk.

Имена файлов и подпись те же, что раньше, так что **у всех, кто сидит на версии на C#, обновление до 5.0.0 придёт само**. Сначала попробуй бету: открой pull request, сборка выйдет как pre-release.

## Что где лежит

| Папка | Что внутри |
| --- | --- |
| `core` | вся логика: сервисы, звук, DJ, очередь, комнаты, пульт, обновления |
| `ui` | интерфейс: HTML, CSS и JS без сборщиков |
| `app` | оболочка Tauri: окно, трей, горячие клавиши, медиа-кнопки Windows |
| `media` | плагин для Android: шторка, экран блокировки, работа в фоне |
| `ci`, `installer` | сборка на GitHub и установщик |
| `tools` | поддельные серверы для проверки, иконки, ключ для apk |

Менять интерфейс удобно без пересборки: `python tools/mock.py 9999`, а рядом `cargo run -p undertone-core --features dev-server --bin undertone-dev` с `UNDERTONE_MOCK=http://127.0.0.1:9999` и `UNDERTONE_UI=ui`, потом открыть адрес из консоли в браузере. Тесты: `cargo test -p undertone-core --lib`.
