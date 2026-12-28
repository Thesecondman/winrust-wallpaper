use crate::{download, log, paths, validate};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::fs::MetadataExt;
use std::path::Path;

const LIMIT: usize = 30;

#[derive(Deserialize)]
struct Feed {
    images: Vec<Photo>,
}

#[derive(Deserialize)]
struct Photo {
    urlbase: String,
    enddate: String,
    wp: bool,
}

#[derive(Default, Serialize, Deserialize, Debug)]
struct Entry {
    key: String,
    date: u32,
    stamp: Option<(u64, u64)>,
}

#[derive(Default, Serialize, Deserialize)]
struct Catalog {
    checked: u32,
    retry: u64,
    entries: Vec<Entry>,
}

pub fn safe(key: &str) -> bool {
    key.strip_prefix("OHR.").is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 120
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

fn fetch(offset: u8) -> io::Result<Vec<Entry>> {
    let mut data = Vec::new();
    download(
        &format!("/HPImageArchive.aspx?format=js&idx={offset}&n=8&mkt=zh-CN"),
        &mut data,
        256 * 1024,
    )?;
    let feed: Feed = serde_json::from_slice(&data)?;
    let rows: Vec<_> = feed
        .images
        .into_iter()
        .filter(|p| p.wp)
        .filter_map(|p| {
            let key = p.urlbase.strip_prefix("/th?id=")?;
            let date = p.enddate.parse().ok()?;
            (safe(key) && (20000101..=29991231).contains(&date)).then(|| Entry {
                key: key.into(),
                date,
                stamp: None,
            })
        })
        .collect();
    if rows.is_empty() {
        return Err(io::Error::other("no eligible Bing images"));
    }
    Ok(rows)
}

impl Catalog {
    fn load(dir: &Path) -> Self {
        if let Some(mut data) = fs::read(dir.join("catalog.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
        {
            data.entries.retain(|e| safe(&e.key));
            return data;
        }
        // Keep the old mod's display order and any existing photos during an offline upgrade.
        let mut data = Self::default();
        let old = fs::read_to_string(dir.join("latest.txt")).unwrap_or_default();
        let mut keys: Vec<_> = old
            .trim_start_matches('\u{feff}')
            .lines()
            .map(String::from)
            .collect();
        if let Ok(files) = fs::read_dir(dir) {
            for file in files.flatten() {
                if let Some(key) = file.file_name().to_string_lossy().strip_suffix(".jpg") {
                    keys.push(key.into());
                }
            }
        }
        data.merge(
            keys.into_iter()
                .filter(|s| safe(s))
                .map(|key| Entry {
                    key,
                    ..Entry::default()
                })
                .collect(),
        );
        data
    }

    fn merge(&mut self, mut incoming: Vec<Entry>) {
        for item in &mut incoming {
            if let Some(old) = self.entries.iter().find(|e| e.key == item.key) {
                item.stamp = old.stamp;
            }
        }
        incoming.append(&mut self.entries);
        incoming.sort_by_key(|e| std::cmp::Reverse(e.date));
        let mut seen = HashSet::new();
        incoming.retain(|e| seen.insert(e.key.clone()));
        incoming.truncate(LIMIT);
        self.entries = incoming;
    }

    fn refresh(&mut self, day: u32, now: u64) -> bool {
        if self.checked == day || now < self.retry {
            return false;
        }
        let old = self.entries.first().map(|e| e.key.clone());
        match fetch(0) {
            Ok(mut fresh) => {
                if self.entries.iter().all(|e| e.date == 0) {
                    match fetch(7) {
                        Ok(history) => fresh.extend(history),
                        Err(e) => log(&format!("history unavailable: {e}")),
                    }
                }
                self.merge(fresh);
                let first = &self.entries[0];
                self.checked = if first.date >= day { day } else { 0 };
                self.retry = if self.checked == 0 { now + 3 * 3600 } else { 0 };
                log(&format!(
                    "feed {} images, latest {} {}",
                    self.entries.len(),
                    first.date,
                    first.key
                ));
                old.as_ref() != Some(&first.key)
            }
            Err(e) => {
                self.retry = now + 1800;
                log(&format!("feed unavailable: {e}"));
                false
            }
        }
    }

    fn save(&self, dir: &Path) -> io::Result<()> {
        let temp = dir.join("catalog.tmp");
        fs::write(&temp, serde_json::to_vec(self)?)?;
        fs::rename(temp, dir.join("catalog.json"))
    }

    fn trim(&self, dir: &Path, current: &str) {
        let Ok(files) = fs::read_dir(dir) else { return };
        for file in files.flatten() {
            let name = file.file_name();
            let Some(key) = name.to_str().and_then(|s| s.strip_suffix(".jpg")) else {
                continue;
            };
            if key != current
                && safe(key)
                && !self.entries.iter().any(|e| e.key == key)
                && let Err(e) = fs::remove_file(file.path())
            {
                log(&format!("retain {key}: {e}"));
            }
        }
    }

    fn choose(&mut self, dir: &Path, current: &str, newest: bool) -> Option<String> {
        let len = self.entries.len();
        let start = if newest {
            0
        } else {
            self.entries
                .iter()
                .position(|e| e.key == current)
                .map_or(0, |i| i + 1)
        };
        let mut online = true;
        for n in 0..len {
            let item = &mut self.entries[(start + n) % len];
            if item.key == current {
                continue;
            }
            let path = dir.join(format!("{}.jpg", item.key));
            if item.cached(&path) {
                return Some(item.key.clone());
            }
            if online {
                match item.get(&path) {
                    Ok(()) => return Some(item.key.clone()),
                    Err(e) => {
                        log(&format!("download {} failed: {e}", item.key));
                        online = false;
                    }
                }
            }
        }
        None
    }
}

impl Entry {
    fn cached(&mut self, path: &Path) -> bool {
        let Ok(meta) = path.metadata() else {
            return false;
        };
        let stamp = (meta.len(), meta.last_write_time());
        if self.stamp == Some(stamp) {
            return true;
        }
        if validate(path).is_err() {
            return false;
        }
        self.stamp = Some(stamp);
        true
    }

    fn get(&mut self, path: &Path) -> io::Result<()> {
        let temp = path.with_extension("jpg.part");
        let result = self.transfer(&temp).and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
        let meta = fs::metadata(path)?;
        self.stamp = Some((meta.len(), meta.last_write_time()));
        log(&format!("downloaded {} {} bytes", self.key, meta.len()));
        Ok(())
    }

    fn transfer(&self, path: &Path) -> io::Result<()> {
        for size in ["UHD", "1920x1080"] {
            let mut file = File::create(path)?;
            let url = format!("/th?id={}_{size}.jpg", self.key);
            match download(&url, &mut file, 24 * 1024 * 1024) {
                Err(e) if e.kind() == io::ErrorKind::NotFound && size == "UHD" => continue,
                result => result?,
            }
            file.flush()?;
            drop(file);
            if validate(path).is_ok() {
                return Ok(());
            }
        }
        Err(io::Error::other("invalid JPEG"))
    }
}

pub fn prepare(current: &str) -> io::Result<String> {
    let dir = &paths().pictures;
    fs::create_dir_all(dir)?;
    let mut data = Catalog::load(dir);
    let newest = data.refresh(crate::china_day(), crate::now());
    let chosen = data.choose(dir, current, newest);
    data.save(dir)?;
    if data.checked != 0 {
        data.trim(dir, current);
    }
    chosen.ok_or_else(|| io::Error::other("no other picture available"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(day: u32) -> Entry {
        Entry {
            key: format!("OHR.Day{day}"),
            date: 20261200 + day,
            stamp: None,
        }
    }

    #[test]
    fn new_day_expires_only_the_oldest_and_preserves_validation() {
        let mut catalog = Catalog::default();
        catalog.merge((1..=30).map(photo).collect());
        catalog.entries[0].stamp = Some((123, 456));
        catalog.merge((24..=31).map(photo).collect());
        assert_eq!(catalog.entries.len(), 30);
        assert_eq!(catalog.entries[0].key, "OHR.Day31");
        assert_eq!(catalog.entries[1].stamp, Some((123, 456)));
        assert_eq!(catalog.entries.last().unwrap().key, "OHR.Day2");
    }

    #[test]
    fn offline_upgrade_keeps_old_order_and_ignores_invalid_names() {
        let dir = std::env::temp_dir().join(format!("bing-rotation-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("latest.txt"),
            "\u{feff}OHR.B\r\nOHR.A\r\nOHR.B\r\nOHR../bad\r\n",
        )
        .unwrap();
        fs::write(dir.join("OHR.C.jpg"), []).unwrap();
        let catalog = Catalog::load(&dir);
        catalog.save(&dir).unwrap();
        let saved = Catalog::load(&dir);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            saved.entries.iter().map(|e| &*e.key).collect::<Vec<_>>(),
            ["OHR.B", "OHR.A", "OHR.C"]
        );
    }
}
