//! App icons that are extracted from executables or loaded from custom image files on a background thread, cached per source path, and handed to the UI as Slint images

use std::collections::{HashMap, HashSet};
use std::path::Path;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

const ICON_PX: u32 = 64;

#[derive(Default)]
pub struct IconCache {
    images: HashMap<String, Image>,
    pending: HashSet<String>,
    failed: HashSet<String>,
}

impl IconCache {
    fn key(source: &str) -> String {
        source.to_lowercase()
    }

    pub fn get(&self, source: &str) -> Option<Image> {
        self.images.get(&Self::key(source)).cloned()
    }

    /// Whether `source` needs loading
    pub fn claim(&mut self, source: &str) -> bool {
        let key = Self::key(source);
        if source.is_empty() || self.images.contains_key(&key) || self.failed.contains(&key) {
            return false;
        }
        self.pending.insert(key)
    }

    pub fn store(&mut self, source: &str, pixels: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        let key = Self::key(source);
        self.pending.remove(&key);
        match pixels {
            Some(buffer) => {
                self.images.insert(key, Image::from_rgba8(buffer));
            }
            None => {
                self.failed.insert(key);
            }
        }
    }

    /// Keep only the icons of `sources`. Loads in progress are kept
    pub fn retain<'a>(&mut self, sources: impl IntoIterator<Item = &'a str>) {
        let keep: HashSet<String> = sources.into_iter().map(Self::key).collect();
        self.images.retain(|key, _| keep.contains(key));
        self.failed.retain(|key| keep.contains(key));
    }

    pub fn forget(&mut self, source: &str) {
        let key = Self::key(source);
        self.images.remove(&key);
        self.failed.remove(&key);
    }
}

fn is_image_file(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            ["png", "jpg", "jpeg", "ico"]
                .iter()
                .any(|x| e.eq_ignore_ascii_case(x))
        })
}

/// Load an icon, don't call on UI thread
pub fn load(source: &str) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    if is_image_file(source) {
        let img = image::open(source)
            .ok()?
            .thumbnail(ICON_PX * 2, ICON_PX * 2)
            .into_rgba8();
        let (w, h) = img.dimensions();
        return Some(SharedPixelBuffer::clone_from_slice(img.as_raw(), w, h));
    }
    if !Path::new(source).exists() {
        return None;
    }
    let icon = irhub_platform::file_icon(source, ICON_PX)?;
    Some(SharedPixelBuffer::clone_from_slice(
        &icon.pixels,
        icon.width,
        icon.height,
    ))
}

/// Load `sources` on background thread
pub fn load_in_background(
    sources: Vec<String>,
    done: impl Fn(String, Option<SharedPixelBuffer<Rgba8Pixel>>) + Send + 'static,
) {
    if sources.is_empty() {
        return;
    }
    crate::app::spawn_thread("irhub-icons", move || {
        for source in sources {
            let pixels = load(&source);
            if pixels.is_none() {
                tracing::debug!("Failed to load icon from {source}");
            }
            done(source, pixels);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retain_drops_icons_that_are_no_longer_shown() {
        let mut cache = IconCache::default();
        for source in [r"C:\A\one.exe", r"C:\B\two.exe", r"C:\C\gone.exe"] {
            assert!(cache.claim(source));
            cache.store(source, Some(SharedPixelBuffer::new(1, 1)));
        }
        assert!(cache.claim(r"C:\D\broken.exe"));
        cache.store(r"C:\D\broken.exe", None);
        assert!(cache.claim(r"C:\E\loading.exe"));

        cache.retain([r"c:\a\ONE.exe", r"C:\B\two.exe"]);
        assert!(cache.get(r"C:\A\one.exe").is_some());
        assert!(cache.get(r"C:\B\two.exe").is_some());
        assert!(cache.get(r"C:\C\gone.exe").is_none());
        // A dropped failure is tried again when the icon is shown again
        assert!(cache.claim(r"C:\D\broken.exe"));
        // A load in progress isn't started twice
        assert!(!cache.claim(r"C:\E\loading.exe"));
    }
}
