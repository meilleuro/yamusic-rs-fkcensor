<div align="center">

<img src="docs/logo.png" width="112" height="112" alt="">

# Яндекс Музыка RS + F_ckCensor


Нативный Rust-клиент Яндекс Музыки на базе [SpolzerMod/yamusic-rs](https://github.com/SpolzerMod/yamusic-rs) со встроенной поддержкой [F_ckCensor](https://github.com/S4YN3X/F_ckCensor).

[![Релиз](https://img.shields.io/github/v/release/meilleuro/yamusic-rs-fkcensor?label=%D1%80%D0%B5%D0%BB%D0%B8%D0%B7&color=ffd60a&labelColor=1c1c1f)](https://github.com/meilleuro/yamusic-rs-fkcensor/releases/latest)
[![Скачиваний](https://img.shields.io/github/downloads/meilleuro/yamusic-rs-fkcensor/total?label=%D1%81%D0%BA%D0%B0%D1%87%D0%B8%D0%B2%D0%B0%D0%BD%D0%B8%D0%B9&color=2b2b30&labelColor=1c1c1f)](https://github.com/meilleuro/yamusic-rs-fkcensor/releases)
[![Лицензия](https://img.shields.io/badge/license-GPL--3.0-ffd60a?labelColor=1c1c1f)](LICENSE)

<a href="https://github.com/meilleuro/yamusic-rs-fkcensor/releases/latest/download/yamusic-rs.exe"><img height="40" alt="Скачать для Windows" src="https://img.shields.io/badge/Windows-%D1%81%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C%20.exe-ffd60a?style=for-the-badge&logo=windows&logoColor=white&labelColor=1c1c1f"></a>

<br><br>

<img src="docs/compare.gif" width="100%" alt="Шторка: слева официальное приложение, справа Яндекс Музыка RS">

<sub>Слева официальное приложение на Electron, справа нативный Яндекс Музыка RS.</sub>

</div>

<br>

Официальная Яндекс Музыка для компьютера работает внутри Electron (Chromium): семь процессов и около 850 МБ оперативной памяти. **Яндекс Музыка RS** повторяет интерфейс оригинала на нативном Rust ([Slint](https://slint.dev) + [Skia](https://skia.org)) в одном файле без инсталлятора, но стандартный [F_ckCensor](https://github.com/S4YN3X/F_ckCensor) не может её пропатчить — он работает только с JS-бандлом `app.asar`.

В этом форке протокол **F_ckCensor v2** встроен прямо в ядро `yamusic-core`.

## Что добавляет интеграция F_ckCensor

- **Автоматический IPC с приложением `F_ckCensor`**: опрос `%LOCALAPPDATA%\F_ckCensor\ipc.json` (и `FkCensor\ipc.json`) и синхронизация каждые 2 секунды с `127.0.0.1:<port>/ym/sync` (`X-FkCensor-Token`).
- **База замен `list_v2.json`**: загрузка из `fcensor-data/FkCensorData`, реакция на сигнал обновления `reloadList`, локальный кэш `%APPDATA%\yamusic-rs\fkcensor_list.json`.
- **Подмена аудио без патча `app.asar`**: перехват потоков воспроизведения (`stream_url`, `mp3_url`, `stream_again`) и сохранения файлов на диск (`flac_url`, `mp3_url`).
- **Восстановление скрытого каталога**: возврат треков с `available: false`, синтез удалённых альбомов и кастомных релизов (`600_000_000_000_000+`), подмена названий, обложек и исполнителей, вставки в дискографию артистов.
- **Поиск и тексты**: дополнительный поиск по удалённым/кастомным трекам и альбомам из `list_v2.json`, загрузка `.lrc` (синхронный текст) и `.txt` из `__fckCensor.lyrics`.
- **Синхронизация лайков и дашборд**: обмен лайками на кастомные и ghost-треки (`likes` / `likeOps` / `likesRev`), передача текущего трека (`NowPlaying`) и событий `replaced` / `failed` в окно `F_ckCensor`.

Технические детали по изменённым модулям вынесены в [FKCENSOR.md](FKCENSOR.md).

## Базовые возможности Яндекс Музыка RS

Всё из оригинального клиента [SpolzerMod/yamusic-rs](https://github.com/SpolzerMod/yamusic-rs): «Моя волна», коллекция, поиск, подкасты и книги, синхронный текст песни, эквалайзер, мини-плеер, плюс:

- классическое оформление, как в старом приложении из Microsoft Store, со своим «Радио»;
- скачивание треков в обычные файлы с обложкой и тегами по папкам «Исполнитель/Альбом»;
- режим «Лёгкий» без анимаций;
- статус «Слушает …» в Discord.

<img src="docs/lyrics.gif" width="100%" alt="Полноэкранный плеер RS: обложка слева, справа текст песни прокручивается вместе с треком">

## Сравнение с оригинальным клиентом (Windows)

| Параметр | Официальное (Electron) | Яндекс Музыка RS |
| :--- | ---: | ---: |
| Память | ~852 МБ | **~64 МБ** |
| Процессы | 7 | **1** |
| Размер на диске | ~356 МБ | **~32.4 МБ** (1 `.exe` с `F_ckCensor`) |
| Нагрузка на CPU | ~2,9% | **~0,4%** |

## Установка и запуск (Windows 10 / 11 x64)

1. Установите и запустите оригинальный [F_ckCensor](https://github.com/S4YN3X/F_ckCensor), включите подмену, папку в F_ckCensor выбирать и патчить не надо, достаточно держать его запущенным.
2. Скачайте [`yamusic-rs.exe`](https://github.com/meilleuro/yamusic-rs-fkcensor/releases/latest/download/yamusic-rs.exe) из раздела Releases и положите в любую папку. Установщик не нужен.
3. Запустите `yamusic-rs.exe` и авторизуйтесь по коду на [ya.ru/device](https://ya.ru/device).
4. Проверьте работу: клиент сам подцепит запущенный `F_ckCensor`. В `%APPDATA%\yamusic-rs\log.txt` появятся строки:
   ```text
   F_ckCensor: связь установлена, подмена включена
   F_ckCensor: список замен обновлён (...)
   ```

> [!NOTE]
> У `.exe` нет цифровой подписи, поэтому SmartScreen при первом запуске может выдать предупреждение — нажмите «Подробнее» → «Выполнить в любом случае».

## Безопасность и сеть

- Пароль от Яндекса приложение не видит: вход идёт по коду через `ya.ru/device`, токен шифруется через Windows DPAPI и отправляется только на `yandex.ru` / `yandex.net`.
- Модуль `fkcensor` обращается только к локальному IPC `F_ckCensor` (`127.0.0.1`) и к репозиторию базы замен `fcensor-data/FkCensorData` (`raw.githubusercontent.com` и `api.github.com`).
- Логи работы пишутся в `%APPDATA%\yamusic-rs\log.txt`, настройки хранятся в `%APPDATA%\yamusic-rs\config.json`.

## Сборка из исходников

Нужен установленный Rust (`1.95+`) и MSVC Build Tools (Windows SDK с `rc.exe`):

```powershell
git clone https://github.com/meilleuro/yamusic-rs-fkcensor
cd yamusic-rs-fkcensor
cargo test --workspace
cargo build --release
```

Готовый файл появится в `target\release\yamusic-rs.exe`. Для быстрой локальной сборки без fat-LTO используйте `cargo build --profile fast`.

## Лицензия и благодарности

- Исходный клиент: [SpolzerMod/yamusic-rs](https://github.com/SpolzerMod/yamusic-rs) — распространяется под лицензией [GNU GPL 3.0](LICENSE) (Copyright © 2026 Spolzer). Все изменения в форке также открыты под `GPL-3.0-only`.
- Экосистема и протокол подмены: [S4YN3X/F_ckCensor](https://github.com/S4YN3X/F_ckCensor) и [fcensor-data/FkCensorData](https://github.com/fcensor-data/FkCensorData).
