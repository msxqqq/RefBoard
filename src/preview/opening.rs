//! Decode long-running overviews outside WebView's request queue. A request
//! that arrives during a decode shares the result, even on a cold cache.
use super::{Media, decode};
use crate::scene::Item;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, OnceLock},
    thread,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};

type Slot = Arc<OnceLock<Option<Vec<u8>>>>;
static JOBS: LazyLock<Mutex<HashMap<u64, Slot>>> = LazyLock::new(Default::default);

pub fn clear() {
    JOBS.lock().unwrap().clear();
}

pub fn begin(items: &[Item], assets: &[Media]) {
    let store: HashMap<_, _> = assets.iter().map(|m| (m.info.id, m)).collect();
    let mut jobs = JOBS.lock().unwrap();
    let mut png = Vec::new();
    let mut jpeg = Vec::new();
    for item in items {
        let Some(&media) = store.get(&item.asset) else {
            continue;
        };
        if jobs.contains_key(&item.asset) {
            continue;
        }
        let area = item
            .props
            .get("baseW")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.)
            * item
                .props
                .get("baseH")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.);
        if area < 10_000_000. {
            continue;
        }
        let queue = match media.info.ext.as_str() {
            "png" => &mut png,
            "jpg" | "jpeg" | "jfif" => &mut jpeg,
            _ => continue,
        };
        jobs.insert(item.asset, Slot::default());
        queue.push((area as u64, media.clone()));
        if jobs.len() >= 192 {
            break;
        }
    }
    drop(jobs);
    let cores = thread::available_parallelism().map_or(4, usize::from);
    start(png, (cores / 4).clamp(1, 4));
    start(jpeg, (cores / 6).clamp(1, 2));
}

fn start(mut batch: Vec<(u64, Media)>, workers: usize) {
    batch.sort_unstable_by_key(|(area, _)| *area);
    let workers = workers.min(batch.len());
    let queue = Arc::new(Mutex::new(batch));
    for _ in 0..workers {
        let queue = queue.clone();
        thread::spawn(move || {
            // Input, painting, and foreground requests must win CPU contention.
            unsafe {
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            loop {
                let Some((area, media)) = queue.lock().unwrap().pop() else {
                    break;
                };
                let slot = JOBS.lock().unwrap().get(&media.info.id).cloned();
                if let Some(slot) = slot {
                    let spec = if area >= 64_000_000 && media.info.ext == "png" {
                        "160&warm=2048"
                    } else {
                        "160"
                    };
                    slot.get_or_init(|| decode(&media, spec).ok());
                }
            }
        });
    }
}
pub(super) fn take(media: &Media) -> Option<Vec<u8>> {
    let slot = JOBS.lock().unwrap().remove(&media.info.id)?;
    slot.get_or_init(|| decode(media, "160").ok()).clone()
}
