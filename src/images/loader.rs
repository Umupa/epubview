use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use crate::doc::ImageRef;
use crate::epub::EpubBook;
use crate::epub::archive::ArchiveSource;
use crate::images::cache::{ImageCache, ImageCacheStats};
use crate::images::decode::{DecodedImage, decode_from_archive};

#[derive(Debug, Clone)]
pub enum ImageStatus {
    Ready(Arc<DecodedImage>),
    Pending,
    Failed(String),
    NotLoaded,
}

enum DecodeOutcome {
    Ok(String),
    Err(String, String),
}

pub struct ImageLoader {
    cache: Arc<ImageCache>,
    req_tx: Option<Sender<String>>,
    res_rx: Receiver<DecodeOutcome>,
    in_flight: HashSet<String>,
    failed: HashMap<String, String>,
    worker: Option<JoinHandle<()>>,
}

impl ImageLoader {
    pub fn from_book(book: &EpubBook) -> io::Result<Self> {
        let archive = book.reopen_archive()?;
        Self::new(archive, book.image_cache())
    }

    pub fn new(mut archive: ArchiveSource, cache: Arc<ImageCache>) -> io::Result<Self> {
        let (req_tx, req_rx) = mpsc::channel::<String>();
        let (res_tx, res_rx) = mpsc::channel::<DecodeOutcome>();
        let worker_cache = Arc::clone(&cache);

        let worker = thread::Builder::new()
            .name("epubview-img-decode".into())
            .spawn(move || {
                while let Ok(href) = req_rx.recv() {
                    if worker_cache.peek(&href).is_some() {
                        let _ = res_tx.send(DecodeOutcome::Ok(href));
                        continue;
                    }
                    match decode_from_archive(&mut archive, &href) {
                        Ok(decoded) => {
                            worker_cache.insert(href.clone(), Arc::new(decoded));
                            let _ = res_tx.send(DecodeOutcome::Ok(href));
                        }
                        Err(err) => {
                            let _ = res_tx.send(DecodeOutcome::Err(href, err.to_string()));
                        }
                    }
                }
            })?;

        Ok(Self {
            cache,
            req_tx: Some(req_tx),
            res_rx,
            in_flight: HashSet::new(),
            failed: HashMap::new(),
            worker: Some(worker),
        })
    }

    pub fn poll_ready(&mut self) -> usize {
        let mut count = 0;
        while let Ok(outcome) = self.res_rx.try_recv() {
            match outcome {
                DecodeOutcome::Ok(href) => {
                    self.in_flight.remove(&href);
                    self.failed.remove(&href);
                    count += 1;
                }
                DecodeOutcome::Err(href, msg) => {
                    self.in_flight.remove(&href);
                    self.failed.insert(href, msg);
                    count += 1;
                }
            }
        }
        count
    }

    pub fn get(&mut self, image: &ImageRef) -> ImageStatus {
        self.poll_ready();
        if let Some(img) = self.cache.peek(&image.href) {
            return ImageStatus::Ready(img);
        }
        if self.in_flight.contains(&image.href) {
            return ImageStatus::Pending;
        }
        if let Some(err) = self.failed.get(&image.href) {
            return ImageStatus::Failed(err.clone());
        }
        ImageStatus::NotLoaded
    }

    pub fn request(&mut self, image: &ImageRef) {
        self.poll_ready();
        if image.href.is_empty()
            || self.cache.peek(&image.href).is_some()
            || self.in_flight.contains(&image.href)
            || self.failed.contains_key(&image.href)
        {
            return;
        }
        if let Some(tx) = &self.req_tx
            && tx.send(image.href.clone()).is_ok()
        {
            self.in_flight.insert(image.href.clone());
        }
    }

    pub fn get_or_request(&mut self, image: &ImageRef) -> ImageStatus {
        match self.get(image) {
            ImageStatus::NotLoaded => {
                self.request(image);
                if self.in_flight.contains(&image.href) {
                    ImageStatus::Pending
                } else {
                    ImageStatus::Failed("image decoder unavailable".into())
                }
            }
            status => status,
        }
    }

    pub fn prefetch(&mut self, images: &[ImageRef]) {
        for img in images {
            self.request(img);
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.in_flight.is_empty()
    }

    pub fn cache_stats(&self) -> ImageCacheStats {
        self.cache.stats()
    }
}

impl Drop for ImageLoader {
    fn drop(&mut self) {
        self.req_tx.take();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
