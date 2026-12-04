use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_SHELF_ITEMS: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShelfItem {
    pub id: String,
    pub path: String,
    pub name: String,
    pub is_image: bool,
    #[serde(default)]
    pub icon_data_url: Option<String>,
    pub added_ms: u64,
}

fn shelf_path() -> PathBuf {
    crate::config::app_data_dir().join("shelf-items.json")
}

pub fn is_image_path(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "webp" | "gif"
    )
}

pub fn load_shelf() -> Vec<ShelfItem> {
    let Ok(raw) = fs::read_to_string(shelf_path()) else {
        return Vec::new();
    };
    let mut items: Vec<ShelfItem> = serde_json::from_str(&raw).unwrap_or_default();
    items.retain(|i| !i.path.is_empty() && Path::new(&i.path).exists());
    items
}

pub fn save_shelf(items: &[ShelfItem]) {
    if let Ok(json) = serde_json::to_string_pretty(items) {
        let _ = fs::write(shelf_path(), json);
    }
}

pub fn push_shelf_paths_in_memory(items: &mut Vec<ShelfItem>, paths: &[String]) -> bool {
    let mut changed = false;
    let base_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    for (idx, p) in paths.iter().enumerate() {
        let trimmed = p.trim();
        if trimmed.is_empty() || !Path::new(trimmed).exists() {
            continue;
        }
        items.retain(|x| !x.path.eq_ignore_ascii_case(trimmed));
        let name = Path::new(trimmed)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(trimmed)
            .to_string();
        let is_image = is_image_path(trimmed);
        let icon_data_url = if is_image {
            None
        } else {
            crate::dock_win::extract_path_icon_data_url(trimmed)
        };
        items.insert(
            0,
            ShelfItem {
                id: format!("shelf-{}-{}", base_ts, idx),
                path: trimmed.to_string(),
                name,
                is_image,
                icon_data_url,
                added_ms: base_ts,
            },
        );
        changed = true;
    }
    if changed {
        items.truncate(MAX_SHELF_ITEMS);
    }
    changed
}

pub fn push_shelf_paths(items: &mut Vec<ShelfItem>, paths: &[String]) -> bool {
    let changed = push_shelf_paths_in_memory(items, paths);
    if changed {
        save_shelf(items);
    }
    changed
}

pub fn remove_shelf_item(items: &mut Vec<ShelfItem>, id: &str) -> bool {
    let before = items.len();
    items.retain(|x| x.id != id);
    if items.len() != before {
        save_shelf(items);
        true
    } else {
        false
    }
}

pub fn clear_shelf(items: &mut Vec<ShelfItem>) {
    if !items.is_empty() {
        items.clear();
        save_shelf(items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_image_extensions() {
        assert!(is_image_path("C:\\Users\\a\\shot.PNG"));
        assert!(is_image_path("photo.jpeg"));
        assert!(!is_image_path("report.pdf"));
    }

    #[test]
    fn push_shelf_paths_dedups_and_caps() {
        let tmp = std::env::temp_dir().join("antibar_shelf_test");
        let _ = fs::create_dir_all(&tmp);
        let mut files = Vec::new();
        for i in 0..14 {
            let p = tmp.join(format!("f{}.txt", i));
            let _ = fs::write(&p, b"x");
            files.push(p.to_string_lossy().to_string());
        }
        let mut items = Vec::new();
        assert!(push_shelf_paths_in_memory(&mut items, &files));
        assert_eq!(items.len(), MAX_SHELF_ITEMS);
        assert!(push_shelf_paths_in_memory(&mut items, &[files[13].clone()]));
        assert_eq!(items.len(), MAX_SHELF_ITEMS);
        let _ = fs::remove_dir_all(&tmp);
    }
}
