# Интеграция F_ckCensor для Яндекс Музыка RS

Нативная поддержка протокола **F_ckCensor** в десктопном клиенте **Яндекс Музыка RS** (`yamusic-rs` v1.2.2, база — [SpolzerMod/yamusic-rs](https://github.com/SpolzerMod/yamusic-rs)).

Поскольку `F_ckCensor` патчит только Electron-сборку (`app.asar`), нативный Rust-клиент не мог перехватывать аудио и метаданные стандартным инъектором. Этот форк реализует совместимый клиент прямо внутри ядра `yamusic-core`.

## Что работает

- **Автономная работа по умолчанию**: встроенная подмена включена сразу без запуска внешнего `F_ckCensor.exe`. Выключается тумблером **«Антицензура (F_ckCensor)»** в настройках (оба скина: modern и classic).
- **Автообновление базы замен**: чтение `list_v2.json` из `fcensor-data/FkCensorData` с проверкой SHA последнего коммита GitHub (`If-None-Match` / пропуск лишней перекачки при `304 Not Modified`), автоматическая проверка каждые 10 минут, локальный кэш `fkcensor_list.json` и кнопка **«Обновить базу F_ckCensor»** в настройках.
- **Опциональный локальный IPC с `F_ckCensor`**: если внешний `F_ckCensor.exe` запущен, опрашивается `%LOCALAPPDATA%\F_ckCensor\ipc.json` (и `FkCensor\ipc.json`) каждые 2 секунды (`http://127.0.0.1:<port>/ym/sync`) для передачи `NowPlaying`, событий `replaced` / `failed` и синхронизации лайков. Закрытие внешнего приложения встроенную подмену не выключает.
- **Подмена аудиопотоков**: воспроизведение (`stream_url`, `mp3_url`, `stream_again`) и сохранение на диск (`flac_url`, `mp3_url`) берут замены из `list_v2.json`.
- **Восстановление каталога**: снятие блокировки `available: false`, подмена названий, обложек и артистов, синтез удалённых альбомов и кастомных треков (`600_000_000_000_000+`), вставки в дискографию исполнителя.
- **Поиск и тексты**: дополнительный поиск по удалённым/кастомным трекам и альбомам из `list_v2.json`, загрузка `.lrc` и `.txt` текстов из `__fckCensor.lyrics`.
- **Синхронизация лайков и телеметрия**: двусторонний обмен лайками на кастомные и ghost-треки (`likes` / `likeOps` / `likesRev`), передача `NowPlaying` и событий `replaced` / `failed` в окно `F_ckCensor`.

## Изменённые файлы

- `crates/core/src/fkcensor.rs` — IPC-клиент, парсер `list_v2.json`, кэш, подмена JSON и синтез треков/альбомов
- `crates/core/src/lib.rs` — подключение модуля `fkcensor`
- `crates/core/src/api/client.rs` — перехват `stream_url`, `mp3_url`, `flac_url`, `stream_again`
- `crates/core/src/api/types.rs` — хуки `parse_track`, `parse_album`, `parse_artist`
- `crates/core/src/api/catalog.rs` — интеграция в `tracks`, `search`, `album`, `artist_full`, `artist_tracks`, `lyrics`
- `crates/core/src/api/collection.rs` — синхронизация лайков (`collection_likes`, `liked_ids`, `like`, `playlist`)
- `crates/core/src/player/engine/loading.rs` — отправка событий `replaced` / `failed`
- `crates/core/src/player/engine/mod.rs` — live-обновление `NowPlaying`
- `src/main.rs` — запуск фонового цикла `yamusic_core::fkcensor::ensure_started()`

## Запуск готового `.exe`

1. Запустите `F_ckCensor.exe` и убедитесь, что подмена включена.
2. Запустите `yamusic-rs.exe` из раздела Releases.
3. Клиент сам подключится к `F_ckCensor` без патча `app.asar` — статус и история треков появятся в окне `F_ckCensor`, а в `%APPDATA%\yamusic-rs\log.txt` запишется строка `F_ckCensor: связь установлена, подмена включена`.

## Сборка из исходников (Windows)

Требуются установленный Rust toolchain (`1.95+`) и MSVC Build Tools (Windows 10/11 SDK с `rc.exe`).

```powershell
cargo test --workspace
cargo build --release
```

Готовый файл появится по пути `target\release\yamusic-rs.exe`. Для быстрой тестовой сборки без fat-LTO используйте `--profile fast`.

## Лицензия и благодарности

- Исходный проект: [SpolzerMod/yamusic-rs](https://github.com/SpolzerMod/yamusic-rs) — распространяется под лицензией **GPL-3.0-only** (см. `LICENSE`).
- Протокол и клиент `F_ckCensor`: [S4YN3X/F_ckCensor](https://github.com/S4YN3X/F_ckCensor).
