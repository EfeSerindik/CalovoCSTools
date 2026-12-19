use crate::models::{app_data_dir, AppSettings};
use crate::util::{log_error, log_info};
use std::fs;
use std::path::{Path, PathBuf};

/// 应用设置持久化：%AppData%\Calovo\settings.json
#[derive(Debug, Clone)]
pub struct SettingsService {
    app_folder: PathBuf,
    settings_file: PathBuf,
}

impl Default for SettingsService {
    fn default() -> Self { Self::new() }
}

impl SettingsService {
    pub fn new() -> Self {
        let app_folder = app_data_dir();
        let settings_file = app_folder.join("settings.json");
        Self { app_folder, settings_file }
    }

    pub fn app_folder_path(&self) -> &Path { &self.app_folder }

    pub fn settings_file_path(&self) -> &Path { &self.settings_file }

    /// 「个性化」裁剪后的 512x512 JPEG 固定落盘路径。
    pub fn personalization_avatar_path(&self) -> PathBuf {
        self.app_folder.join("personalization").join("avatar.jpg")
    }

    pub fn load(&self) -> AppSettings {
        match fs::read_to_string(&self.settings_file) {
            Ok(text) => match serde_json::from_str::<AppSettings>(text.trim_start_matches('\u{feff}')) {
                Ok(s) => s.normalized(),
                Err(e) => {
                    log_error(format!("读取应用设置失败，按默认设置处理：{}", e));
                    AppSettings::default()
                }
            },
            Err(_) => AppSettings::default(),
        }
    }

    pub fn save(&self, settings: &AppSettings) {
        if let Err(e) = fs::create_dir_all(&self.app_folder) {
            log_error(format!("保存应用设置失败（创建目录）：{}", e));
            return;
        }
        let temp = self.app_folder.join(format!(
            "settings.json.{}.tmp",
            uuid::Uuid::new_v4().simple()
        ));
        let result = (|| -> Result<(), String> {
            let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
            fs::write(&temp, json).map_err(|e| e.to_string())?;
            if self.settings_file.exists() {
                if fs::rename(&temp, &self.settings_file).is_err() {
                    let _ = fs::remove_file(&self.settings_file);
                    fs::rename(&temp, &self.settings_file).map_err(|e| e.to_string())?;
                }
            } else {
                fs::rename(&temp, &self.settings_file).map_err(|e| e.to_string())?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            log_error(format!("保存应用设置失败：{}", e));
            let _ = fs::remove_file(&temp);
        } else {
            log_info("应用设置已保存");
        }
    }

    pub fn update<F: FnOnce(&mut AppSettings)>(&self, f: F) -> AppSettings {
        let mut settings = self.load();
        f(&mut settings);
        self.save(&settings);
        settings
    }
}
