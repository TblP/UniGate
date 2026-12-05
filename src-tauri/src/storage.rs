//! Общий слой персиста: атомарное чтение/запись JSON в каталоге конфигурации.
//! Используется и настройками, и профилями.

use serde::{de::DeserializeOwned, Serialize};
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

/// Полный путь к файлу в каталоге конфигурации (каталог гарантированно существует).
pub fn path(app: &AppHandle, file: &str) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join(file))
}

/// Каталог конфигурации приложения, гарантируя его существование.
/// На Windows — `%APPDATA%/com.unigate.app`.
fn config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("не удалось определить каталог конфигурации: {e}"))?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("не удалось создать каталог конфигурации: {e}"))?;
    Ok(dir)
}

/// Читает JSON-файл. Если файла нет — `T::default()`.
/// Битый файл не валит приложение: логируем и откатываемся на дефолт.
pub fn read_json<T: DeserializeOwned + Default>(app: &AppHandle, file: &str) -> Result<T, String> {
    let path = config_dir(app)?.join(file);
    if !path.exists() {
        return Ok(T::default());
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("не удалось прочитать {}: {e}", path.display()))?;
    match serde_json::from_str::<T>(&raw) {
        Ok(value) => Ok(value),
        Err(e) => {
            eprintln!("{file} повреждён ({e}), откат на значения по умолчанию");
            Ok(T::default())
        }
    }
}

/// Атомарно (temp + rename) пишет значение в JSON-файл.
pub fn write_json<T: Serialize + ?Sized>(
    app: &AppHandle,
    file: &str,
    value: &T,
) -> Result<(), String> {
    write_atomic(app, file, value, false)
}

/// Атомарно пишет JSON, который содержит секреты (ключи, пароли, токены).
///
/// На Unix временный файл получает права 0600 ДО rename — иначе между
/// созданием и сменой прав файл читаем группой/остальными (umask 022 даёт
/// 0644). На Windows и Android POSIX-прав нет (каталог приложения уже
/// ограничен профилем пользователя/песочницей), поэтому это no-op.
pub fn write_secret<T: Serialize + ?Sized>(
    app: &AppHandle,
    file: &str,
    value: &T,
) -> Result<(), String> {
    write_atomic(app, file, value, true)
}

fn write_atomic<T: Serialize + ?Sized>(
    app: &AppHandle,
    file: &str,
    value: &T,
    secret: bool,
) -> Result<(), String> {
    let path = config_dir(app)?.join(file);
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| format!("не удалось сериализовать {file}: {e}"))?;
    let tmp = path.with_extension("tmp");
    write_tmp(&tmp, json.as_bytes(), secret)?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("не удалось заменить {}: {e}", path.display()))?;
    Ok(())
}

/// Атомарно пишет сырой текст (не JSON), содержащий секреты — например,
/// `.conf` AmneziaWG для awg-shim. Возвращает итоговый путь.
pub fn write_text_secret(
    app: &AppHandle,
    file: &str,
    contents: &str,
) -> Result<PathBuf, String> {
    let path = config_dir(app)?.join(file);
    let tmp = path.with_extension("tmp");
    write_tmp(&tmp, contents.as_bytes(), true)?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("не удалось заменить {}: {e}", path.display()))?;
    Ok(path)
}

/// Запись temp-файла с (опционально) правами 0600 ДО rename.
/// На Windows/Android POSIX-прав нет — там это no-op.
fn write_tmp(tmp: &std::path::Path, bytes: &[u8], secret: bool) -> Result<(), String> {
    // Сносим возможный хвост от прошлого падения: иначе OpenOptions.mode не
    // применится (mode действует только при создании нового файла).
    let _ = std::fs::remove_file(tmp);
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        if secret {
            opts.mode(0o600);
        }
        let mut file = opts
            .open(tmp)
            .map_err(|e| format!("не удалось записать {}: {e}", tmp.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("не удалось записать {}: {e}", tmp.display()))?;
        return Ok(());
    }
    #[cfg(not(unix))]
    {
        let _ = secret;
        std::fs::write(tmp, bytes)
            .map_err(|e| format!("не удалось записать {}: {e}", tmp.display()))?;
        Ok(())
    }
}
