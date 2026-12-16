# Slint 1.19.1 с выделяемым текстом

`i-slint-core` и `i-slint-compiler` 1.19.1 с crates.io, подключены через `[patch.crates-io]` в `Cargo.toml` и `android/Cargo.toml`. Все отличия от оригинала — в `slint-1.19.1.patch`.

В Slint мышью выделяется только `StyledText`, но у него нет веса шрифта, многоточия и обычного клика, без которых не повторить вёрстку оригинала. Патч добавляет `StyledText`:

- `font-weight`, `letter-spacing`, `overflow`, `wrap` — как у `Text` (`wrap` по умолчанию `word-wrap`, как раньше);
- `clicked()` — клик без протяжки вне ссылки, с ним над текстом курсор-указатель;
- `has-hover`;
- некликабельный текст без протяжки пропускает движение мыши к `TouchArea` под ним, а не левые кнопки — всегда.

Компилятор неявно превращает `string` в `styled-text` как простой текст, без разметки.

В интерфейсе это компонент `Label` из `ui/widgets.slint`.

При обновлении Slint: скачать новые `i-slint-core` и `i-slint-compiler`, положить сюда и применить патч из этой папки:

```sh
patch -p0 < slint-1.19.1.patch
```
